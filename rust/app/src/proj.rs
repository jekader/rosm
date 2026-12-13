//! Manual Rust port of JOSM's projection core, for the `project` CLI command.
//!
//! This is a hand-written port (the Java bridge only takes `public static` methods, and the
//! projection math is OO). All 14 `Proj` classes of `data/projection/proj` are ported:
//! lonlat, merc, tmerc, lcc, eqc, sinu, cass, stere, sterea, somerc, aea, laea, aeqd and
//! omerc, plus the WGS84/spherical ellipsoids, EPSG resolution from the embedded
//! `custom-epsg`, and the `+proj=…` parameter parser.
//!
//! Behavior is held to the original by `app replay` (CLI stdout/stderr/exit code), not by the
//! per-unit bridge.

use std::collections::HashMap;
use std::f64::consts::PI;
use std::sync::OnceLock;

use fancy_regex::Regex;

const TO_DEGREES: f64 = 180.0 / PI;
const TO_RADIANS: f64 = PI / 180.0;

fn to_degrees(a: f64) -> f64 {
    a * TO_DEGREES
}

fn to_radians(a: f64) -> f64 {
    a * TO_RADIANS
}

fn normalize_lon(lon: f64) -> f64 {
    if (-180.0..=180.0).contains(&lon) {
        return lon;
    }
    let lon = lon % 360.0;
    if lon > 180.0 {
        lon - 360.0
    } else if lon < -180.0 {
        lon + 360.0
    } else {
        lon
    }
}

/// `ObliqueMercator.normalizeLonRad`.
fn normalize_lon_rad(a: f64) -> f64 {
    to_radians(normalize_lon(to_degrees(a)))
}

// ---------------------------------------------------------------------------
// Float output: Java's `Double.toString`, byte-for-byte.
// ---------------------------------------------------------------------------

pub fn java_double_to_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".to_string();
    }
    if x == f64::INFINITY {
        return "Infinity".to_string();
    }
    if x == f64::NEG_INFINITY {
        return "-Infinity".to_string();
    }
    if x == 0.0 {
        return if x.is_sign_negative() {
            "-0.0".to_string()
        } else {
            "0.0".to_string()
        };
    }
    // Rust's `{:e}` gives the shortest round-trip digits (same digits as Java's
    // Double.toString); only the notation differs.
    let s = format!("{x:e}");
    let (mantissa, exp) = s.split_once('e').expect("scientific has e");
    let exp: i32 = exp.parse().expect("exponent");
    let (sign, mantissa) = match mantissa.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", mantissa),
    };
    let (int_digit, frac_digits) = match mantissa.split_once('.') {
        Some((i, f)) => (i, f),
        None => (mantissa, ""),
    };
    let mut digits = String::from(int_digit);
    digits.push_str(frac_digits);
    if (-3..7).contains(&exp) {
        // Decimal notation. Keep the position signed: for |x| < 1 it is
        // zero or negative, and casting it to usize first wrapped it to a
        // huge number and looped until the process ran out of memory.
        let decimal_pos = exp as i64 + 1;
        if decimal_pos <= 0 {
            let mut out = String::from("0.");
            for _ in 0..(-decimal_pos) {
                out.push('0');
            }
            out.push_str(&digits);
            format!("{sign}{out}")
        } else {
            let decimal_pos = decimal_pos as usize;
            if decimal_pos >= digits.len() {
                let mut out = String::from(&digits);
                for _ in 0..(decimal_pos - digits.len()) {
                    out.push('0');
                }
                format!("{sign}{out}.0")
            } else {
                let (a, b) = digits.split_at(decimal_pos);
                format!("{sign}{a}.{b}")
            }
        }
    } else {
        // Computerized scientific notation.
        let frac = if frac_digits.is_empty() {
            "0"
        } else {
            frac_digits
        };
        format!("{sign}{int_digit}.{frac}E{exp}")
    }
}

// ---------------------------------------------------------------------------
// The `+proj=…` parameter parser and `+init=` resolution (simplified: values only).
// ---------------------------------------------------------------------------

/// The `Param` table: key -> (canonical key, has value).
fn param(key: &str) -> Option<(&'static str, bool)> {
    Some(match key {
        "x_0" => ("x_0", true),
        "y_0" => ("y_0", true),
        "lon_0" => ("lon_0", true),
        "pm" => ("pm", true),
        "k_0" | "k" => ("k_0", true),
        "ellps" => ("ellps", true),
        "a" => ("a", true),
        "es" => ("es", true),
        "rf" => ("rf", true),
        "f" => ("f", true),
        "b" => ("b", true),
        "datum" => ("datum", true),
        "towgs84" => ("towgs84", true),
        "nadgrids" => ("nadgrids", true),
        "proj" => ("proj", true),
        "lat_0" => ("lat_0", true),
        "lat_1" => ("lat_1", true),
        "lat_2" => ("lat_2", true),
        "lat_ts" => ("lat_ts", true),
        "lonc" => ("lonc", true),
        "alpha" => ("alpha", true),
        "gamma" => ("gamma", true),
        "no_off" => ("no_off", false),
        "no_uoff" => ("no_uoff", false),
        "lon_1" => ("lon_1", true),
        "lon_2" => ("lon_2", true),
        "wktext" => ("wktext", false),
        "units" => ("units", true),
        "no_defs" => ("no_defs", false),
        "init" => ("init", true),
        "to_meter" => ("to_meter", true),
        "axis" => ("axis", true),
        "zone" => ("zone", true),
        "south" => ("south", false),
        "vunits" => ("vunits", true),
        "wmssrs" => ("wmssrs", true),
        "bounds" => ("bounds", true),
        _ => return None,
    })
}

fn parse_part(part: &str) -> Option<(String, Option<String>)> {
    let rest = part.strip_prefix('+')?;
    let key_len = rest
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    if key_len == 0 {
        return None;
    }
    let key = &rest[..key_len];
    let after = &rest[key_len..];
    if after.is_empty() {
        Some((key.to_string(), None))
    } else {
        after
            .strip_prefix('=')
            .map(|v| (key.to_string(), Some(v.to_string())))
    }
}

/// Parses `pref` into a parameter map. `None` value for a no-value parameter.
fn parse_parameter_list(
    pref: &str,
    ignore_unknown: bool,
) -> Result<HashMap<String, Option<String>>, String> {
    let trimmed = pref.trim_matches(|c: char| c <= '\u{20}');
    let mut map = HashMap::new();
    if trimmed.is_empty() {
        return Ok(map);
    }
    let ws = Regex::new(r"\s+").map_err(|_| "regex".to_string())?;
    for part in ws.split(trimmed) {
        let part = part.map_err(|_| "regex".to_string())?;
        match parse_part(part) {
            Some((mut key, mut value)) => {
                if key == "proj"
                    && value
                        .as_deref()
                        .is_some_and(|v| matches!(v, "longlat" | "latlon" | "latlong"))
                {
                    value = Some("lonlat".to_string());
                }
                match param(&key) {
                    None => {
                        if !ignore_unknown {
                            return Err(format!("Unknown parameter: '{key}'."));
                        }
                    }
                    Some((canonical, has_value)) => {
                        if has_value && value.is_none() {
                            return Err(format!("Value expected for parameter '{key}'."));
                        }
                        if !has_value && value.is_some() {
                            return Err(format!("No value expected for parameter '{key}'."));
                        }
                        key = canonical.to_string();
                        map.insert(key, value);
                    }
                }
            }
            None => {
                if part.starts_with('+') {
                    return Err(format!("Unexpected parameter format ('{part}')"));
                }
                return Err(format!(
                    "Parameter must begin with a '+' character (found '{part}')"
                ));
            }
        }
    }
    Ok(map)
}

fn epsg_inits() -> &'static Vec<(String, String)> {
    static INITS: OnceLock<Vec<(String, String)>> = OnceLock::new();
    INITS.get_or_init(|| {
        let data = include_str!("data/custom-epsg");
        let mut result = Vec::new();
        for line in data.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix('<')
                && let Some(body) = rest.strip_suffix("<>")
                && let Some(gt) = body.find('>')
            {
                let code = format!("EPSG:{}", &body[..gt]);
                let definition = body[gt + 1..].trim().to_string();
                result.push((code, definition));
            }
        }
        result
    })
}

fn get_init(code: &str) -> Option<String> {
    let upper = code.to_uppercase();
    epsg_inits()
        .iter()
        .find(|(c, _)| *c == upper)
        .map(|(_, d)| d.clone())
}

/// Resolves `+init=` references into a full parameter map.
fn resolve_inits(
    mut parameters: HashMap<String, Option<String>>,
    ignore_unknown: bool,
) -> Result<HashMap<String, Option<String>>, String> {
    if let Some(init) = parameters.get("init").and_then(|v| v.clone()) {
        let definition = get_init(&init)
            .ok_or_else(|| format!("Value '{init}' for option +init not supported."))?;
        let mut initp = parse_parameter_list(&definition, ignore_unknown)?;
        // putAll(parameters): outer parameters override the init definition.
        for (k, v) in parameters.drain() {
            initp.insert(k, v);
        }
        parameters = initp;
    }
    Ok(parameters)
}

// ---------------------------------------------------------------------------
// Ellipsoids.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Ellipsoid {
    a: f64,
    e2: f64,
    e: f64,
    spherical: bool,
    /// Whether this is `Ellipsoid.WGS84` itself (Java compares such objects by identity).
    wgs84: bool,
}

impl Ellipsoid {
    fn create_ab(a: f64, b: f64) -> Self {
        let e2 = (a * a - b * b) / (a * a);
        let e = e2.sqrt();
        Self {
            a,
            e2,
            e,
            spherical: a == b,
            wgs84: false,
        }
    }

    fn create_arf(a: f64, rf: f64) -> Self {
        let f = 1.0 / rf;
        let e2 = f * (2.0 - f);
        Self {
            a,
            e2,
            e: e2.sqrt(),
            spherical: false,
            wgs84: false,
        }
    }

    fn wgs84() -> Self {
        Self {
            wgs84: true,
            ..Self::create_arf(6_378_137.0, 298.257_223_563)
        }
    }

    /// `Ellipsoid.latLon2Cart`: geodetic degrees to earth-centred cartesian meters.
    fn lat_lon_to_cart(&self, lat: f64, lon: f64) -> [f64; 3] {
        let phi = to_radians(lat);
        let lambda = to_radians(lon);
        let rn = self.a / (1.0 - self.e2 * phi.sin().powi(2)).sqrt();
        [
            rn * phi.cos() * lambda.cos(),
            rn * phi.cos() * lambda.sin(),
            rn * (1.0 - self.e2) * phi.sin(),
        ]
    }

    /// `Ellipsoid.cart2LatLon(xyz, 1e-11)`: earth-centred cartesian meters to degrees.
    fn cart_to_lat_lon(&self, xyz: [f64; 3]) -> (f64, f64) {
        let [x, y, z] = xyz;
        let norm = (x * x + y * y).sqrt();
        let lg = 2.0 * (y / (x + norm)).atan();
        let mut lt =
            (z / (norm * (1.0 - (self.a * self.e2 / (x * x + y * y + z * z).sqrt())))).atan();
        let mut delta = 1.0;
        while delta > 1e-11 {
            let s2 = lt.sin().powi(2);
            let l = ((z / norm)
                / (1.0 - (self.a * self.e2 * lt.cos() / (norm * (1.0 - self.e2 * s2).sqrt()))))
            .atan();
            delta = (l - lt).abs();
            lt = l;
        }
        (to_degrees(lt), to_degrees(lg))
    }
}

// ---------------------------------------------------------------------------
// Datums (data/projection/datum): transforms between the projection ellipsoid
// and WGS84.
// ---------------------------------------------------------------------------

enum Datum {
    /// `NullDatum` / `WGS84Datum` / `GRS80Datum`: coordinates are passed through.
    Null,
    /// `CentricDatum`: a different ellipsoid without shift, rotation or scale.
    Centric(Ellipsoid),
    /// `ThreeParameterDatum`: geocentric offsets in meters.
    Three {
        dx: f64,
        dy: f64,
        dz: f64,
        ellps: Ellipsoid,
    },
    /// `SevenParameterDatum`: Bursa-Wolf offsets, rotations and scale.
    Seven {
        dx: f64,
        dy: f64,
        dz: f64,
        rx: f64,
        ry: f64,
        rz: f64,
        s: f64,
        ellps: Ellipsoid,
    },
}

impl Datum {
    /// `Datum.fromWGS84`: WGS84 degrees to this datum's coordinates.
    fn local_coords(&self, lat: f64, lon: f64) -> (f64, f64) {
        match self {
            Datum::Null => (lat, lon),
            Datum::Centric(ellps) => {
                ellps.cart_to_lat_lon(Ellipsoid::wgs84().lat_lon_to_cart(lat, lon))
            }
            Datum::Three { dx, dy, dz, ellps } => {
                let mut xyz = Ellipsoid::wgs84().lat_lon_to_cart(lat, lon);
                xyz[0] -= dx;
                xyz[1] -= dy;
                xyz[2] -= dz;
                ellps.cart_to_lat_lon(xyz)
            }
            Datum::Seven {
                dx,
                dy,
                dz,
                rx,
                ry,
                rz,
                s,
                ellps,
            } => {
                let xyz = Ellipsoid::wgs84().lat_lon_to_cart(lat, lon);
                let x = (1.0 - s) * (-dx + xyz[0] + ((-dz + xyz[2]) * -ry - (-dy + xyz[1]) * -rz));
                let y = (1.0 - s) * (-dy + xyz[1] + ((-dx + xyz[0]) * -rz - (-dz + xyz[2]) * -rx));
                let z = (1.0 - s) * (-dz + xyz[2] + ((-dy + xyz[1]) * -rx - (-dx + xyz[0]) * -ry));
                ellps.cart_to_lat_lon([x, y, z])
            }
        }
    }

    /// `Datum.toWGS84`: this datum's degrees to WGS84 degrees.
    fn to_wgs84(&self, lat: f64, lon: f64) -> (f64, f64) {
        match self {
            Datum::Null => (lat, lon),
            Datum::Centric(ellps) => {
                Ellipsoid::wgs84().cart_to_lat_lon(ellps.lat_lon_to_cart(lat, lon))
            }
            Datum::Three { dx, dy, dz, ellps } => {
                let mut xyz = ellps.lat_lon_to_cart(lat, lon);
                xyz[0] += dx;
                xyz[1] += dy;
                xyz[2] += dz;
                Ellipsoid::wgs84().cart_to_lat_lon(xyz)
            }
            Datum::Seven {
                dx,
                dy,
                dz,
                rx,
                ry,
                rz,
                s,
                ellps,
            } => {
                let xyz = ellps.lat_lon_to_cart(lat, lon);
                let x = dx + xyz[0] * (1.0 + s) + xyz[2] * ry - xyz[1] * rz;
                let y = dy + xyz[1] * (1.0 + s) + xyz[0] * rz - xyz[2] * rx;
                let z = dz + xyz[2] * (1.0 + s) + xyz[1] * rx - xyz[0] * ry;
                Ellipsoid::wgs84().cart_to_lat_lon([x, y, z])
            }
        }
    }

    fn is_three_or_seven(&self) -> bool {
        matches!(self, Datum::Three { .. } | Datum::Seven { .. })
    }
}

/// `Projections.getDatum(id)`: the datum and the ellipsoid it implies.
fn datum_definition(id: &str) -> Option<(Datum, Ellipsoid)> {
    let seven = |ellps: Ellipsoid, dx: f64, dy: f64, dz: f64, rx: f64, ry: f64, rz: f64, s: f64| {
        Datum::Seven {
            dx,
            dy,
            dz,
            rx: to_radians(rx / 3600.0),
            ry: to_radians(ry / 3600.0),
            rz: to_radians(rz / 3600.0),
            s: s / 1e6,
            ellps,
        }
    };
    Some(match id {
        "WGS84" => (Datum::Null, Ellipsoid::wgs84()),
        "NAD83" => (
            Datum::Null,
            Ellipsoid::create_arf(6_378_137.0, 298.257_222_101),
        ),
        "carthage" => (
            Datum::Three {
                dx: -263.0,
                dy: 6.0,
                dz: 431.0,
                ellps: ellipsoid_by_id("clrk80ign").expect("known ellipsoid"),
            },
            ellipsoid_by_id("clrk80ign").expect("known ellipsoid"),
        ),
        "GGRS87" => (
            Datum::Three {
                dx: -199.87,
                dy: 74.79,
                dz: 246.62,
                ellps: ellipsoid_by_id("GRS80").expect("known ellipsoid"),
            },
            ellipsoid_by_id("GRS80").expect("known ellipsoid"),
        ),
        "hermannskogel" => {
            let e = ellipsoid_by_id("bessel").expect("known ellipsoid");
            (
                seven(e, 577.326, 90.129, 463.919, 5.137, 1.474, 5.297, 2.4232),
                e,
            )
        }
        "ire65" => {
            let e = ellipsoid_by_id("mod_airy").expect("known ellipsoid");
            (
                seven(e, 482.530, -130.596, 564.557, -1.042, -0.214, -0.631, 8.15),
                e,
            )
        }
        "nzgd49" => {
            let e = ellipsoid_by_id("intl").expect("known ellipsoid");
            (
                seven(e, 59.47, -5.04, 187.44, 0.47, -0.1, 1.024, -4.5993),
                e,
            )
        }
        "OSGB36" => {
            let e = ellipsoid_by_id("airy").expect("known ellipsoid");
            (
                seven(
                    e, 446.448, -125.157, 542.060, 0.1502, 0.2470, 0.8421, -20.4894,
                ),
                e,
            )
        }
        "potsdam" => {
            let e = ellipsoid_by_id("bessel").expect("known ellipsoid");
            (seven(e, 598.1, 73.7, 418.2, 0.202, 0.045, -2.455, 6.7), e)
        }
        _ => return None,
    })
}

/// `CustomProjection.parseToWGS84`: the `+towgs84=` datum for the given ellipsoid.
fn parse_towgs84(param_list: &str, ellps: Ellipsoid) -> Result<Datum, String> {
    let parts: Vec<&str> = param_list.split(',').collect();
    if parts.len() != 3 && parts.len() != 7 {
        return Err(
            "Unexpected number of arguments for parameter 'towgs84' (must be 3 or 7)".to_string(),
        );
    }
    let mut v = Vec::with_capacity(parts.len());
    for part in parts {
        v.push(
            part.parse::<f64>()
                .map_err(|_| format!("Unable to parse value of parameter 'towgs84' ('{part}')"))?,
        );
    }
    if v.iter().all(|x| *x == 0.0) {
        return Ok(if ellps.wgs84 {
            Datum::Null
        } else {
            Datum::Centric(ellps)
        });
    }
    if v[3..].iter().all(|x| *x == 0.0) {
        Ok(Datum::Three {
            dx: v[0],
            dy: v[1],
            dz: v[2],
            ellps,
        })
    } else {
        Ok(Datum::Seven {
            dx: v[0],
            dy: v[1],
            dz: v[2],
            rx: to_radians(v[3] / 3600.0),
            ry: to_radians(v[4] / 3600.0),
            rz: to_radians(v[5] / 3600.0),
            s: v[6] / 1e6,
            ellps,
        })
    }
}

// ---------------------------------------------------------------------------
// Projections.
// ---------------------------------------------------------------------------

enum Proj {
    LonLat {
        a: f64,
    },
    Mercator {
        e: f64,
        spherical: bool,
        scale_factor: f64,
    },
    /// Transverse Mercator (`TransverseMercator.java`), including the optional `+gamma=`
    /// rotation. The central meridian, scale and false easting/northing stay in the pipeline.
    TransverseMercator {
        e2: f64,
        eb2: f64,
        ml0: f64,
        sin_rot: f64,
        cos_rot: f64,
        en: [f64; 5],
    },
    /// Lambert Conformal Conic (`LambertConformalConic.java`), 1SP and 2SP.
    LambertConformalConic {
        e: f64,
        n: f64,
        f: f64,
        r0: f64,
    },
    /// Equidistant Cylindrical (`EquidistantCylindrical.java`), `+proj=eqc`.
    EquidistantCylindrical {
        cos_standard_parallel: f64,
    },
    /// Sinusoidal (`Sinusoidal.java`), `+proj=sinu`.
    Sinusoidal {
        e2: f64,
        spherical: bool,
        en: [f64; 5],
    },
    /// Cassini-Soldner (`CassiniSoldner.java`), `+proj=cass`.
    CassiniSoldner {
        e2: f64,
        ml0: f64,
        phi0: f64,
        spherical: bool,
        en: [f64; 5],
    },
    /// Polar Stereographic (`PolarStereographic.java`), `+proj=stere`.
    PolarStereographic {
        k0: f64,
        south_pole: bool,
        e: f64,
    },
    /// Double Stereographic (`DoubleStereographic.java`), `+proj=sterea`.
    DoubleStereographic {
        n: f64,
        c: f64,
        chi0: f64,
        r: f64,
        e: f64,
        e2: f64,
    },
    /// Swiss Oblique Mercator (`SwissObliqueMercator.java`), `+proj=somerc`.
    SwissObliqueMercator {
        kr: f64,
        alpha: f64,
        b0: f64,
        k: f64,
        e: f64,
    },
    /// Albers Equal Area (`AlbersEqualArea.java`), `+proj=aea`.
    AlbersEqualArea {
        n: f64,
        n2: f64,
        c: f64,
        rho0: f64,
        ec: f64,
        e: f64,
        e2: f64,
        spherical: bool,
    },
    /// Lambert Azimuthal Equal Area (`LambertAzimuthalEqualArea.java`), `+proj=laea`.
    LambertAzimuthalEqualArea {
        mode: LaeaMode,
        sinb1: f64,
        cosb1: f64,
        xmf: f64,
        ymf: f64,
        qp: f64,
        dd: f64,
        rq: f64,
        apa: [f64; 3],
        latitude_of_origin: f64,
        e: f64,
        e2: f64,
    },
    /// Azimuthal Equidistant (`AzimuthalEquidistant.java`), `+proj=aeqd`. Only the polar
    /// aspects initialize; the equatorial and oblique aspects are rejected like in the original.
    AzimuthalEquidistant {
        mode: AeqdMode,
        central_meridian: f64,
        latitude_of_origin: f64,
        sinph0: f64,
        cosph0: f64,
        mp: f64,
        spherical: bool,
        e2: f64,
        en: [f64; 5],
    },
    /// Oblique Mercator (`ObliqueMercator.java`), `+proj=omerc`.
    ObliqueMercator {
        b: f64,
        g: f64,
        arb: f64,
        ab: f64,
        bra: f64,
        v_pole_n: f64,
        v_pole_s: f64,
        sin_gamma0: f64,
        cos_gamma0: f64,
        sin_rot: f64,
        cos_rot: f64,
        uc: f64,
        central_meridian: f64,
        e: f64,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum LaeaMode {
    Oblique,
    Equatorial,
    NorthPole,
    SouthPole,
}

#[derive(Clone, Copy, PartialEq)]
enum AeqdMode {
    NorthPolar,
    SouthPolar,
    /// The maths below handles the equatorial form, but the constructor rejects it until it
    /// is ported, so no value of this variant is built today.
    #[allow(dead_code)]
    Equatorial,
}

/// Snyder equation (3-12), shared by `AlbersEqualArea` and `LambertAzimuthalEqualArea`.
/// `eps` is the eccentricity threshold each class uses to treat the ellipsoid as a sphere.
fn qsfn(sinphi: f64, e: f64, e2: f64, eps: f64) -> f64 {
    if e >= eps {
        let con = e * sinphi;
        (1.0 - e2) * (sinphi / (1.0 - con * con) - (0.5 / e) * ((1.0 - con) / (1.0 + con)).ln())
    } else {
        sinphi + sinphi
    }
}

/// `AlbersEqualArea.phi1`: latitude from the authalic value `qs` (Snyder 3-16), iteratively.
fn aea_phi1(qs: f64, e: f64, e2: f64) -> f64 {
    let tone_es = 1.0 - e2;
    let mut phi = (0.5 * qs).asin();
    if e < 1e-6 {
        return phi;
    }
    for _ in 0..15 {
        let sinpi = phi.sin();
        let cospi = phi.cos();
        let con = e * sinpi;
        let com = 1.0 - con * con;
        let dphi = 0.5 * com * com / cospi
            * (qs / tone_es - sinpi / com + 0.5 / e * ((1.0 - con) / (1.0 + con)).ln());
        phi += dphi;
        if dphi.abs() <= 1e-10 {
            return phi;
        }
    }
    phi
}

/// `LambertAzimuthalEqualArea.authlat`: latitude from the authalic latitude.
fn authlat(beta: f64, apa: &[f64; 3]) -> f64 {
    let t = beta + beta;
    beta + apa[0] * t.sin() + apa[1] * (t + t).sin() + apa[2] * (t + t + t).sin()
}

impl Proj {
    /// project(latRad, lonRad) -> [east', north'] (before `a * k0` in the pipeline).
    fn project(&self, lat: f64, lon: f64) -> (f64, f64) {
        match self {
            Proj::LonLat { a } => (to_degrees(lon) / a, to_degrees(lat) / a),
            Proj::Mercator { e, spherical, .. } => {
                if lat.abs() > (PI / 2.0 - 1e-6) {
                    return (0.0, 0.0);
                }
                let y = if *spherical {
                    (PI / 4.0 + 0.5 * lat).tan().ln()
                } else {
                    -tsfn(lat, lat.sin(), *e).ln()
                };
                (lon, y)
            }
            Proj::TransverseMercator {
                e2,
                eb2,
                ml0,
                sin_rot,
                cos_rot,
                en,
            } => {
                let sinphi = lat.sin();
                let cosphi = lat.cos();
                let mut t = if cosphi.abs() > 1e-6 {
                    sinphi / cosphi
                } else {
                    0.0
                };
                t *= t;
                let mut al = cosphi * lon;
                let als = al * al;
                al /= (1.0 - e2 * sinphi * sinphi).sqrt();
                let n = eb2 * cosphi * cosphi;

                let mut y = mlfn(lat, sinphi, cosphi, en) - ml0
                    + sinphi
                        * al
                        * lon
                        * (1.0 / 2.0)
                        * (1.0
                            + (1.0 / 12.0)
                                * als
                                * (5.0 - t
                                    + n * (9.0 + 4.0 * n)
                                    + (1.0 / 30.0)
                                        * als
                                        * (61.0
                                            + t * (t - 58.0)
                                            + n * (270.0 - 330.0 * t)
                                            + (1.0 / 56.0)
                                                * als
                                                * (1385.0 + t * (t * (543.0 - t) - 3111.0)))));
                let mut x = al
                    * (1.0
                        + (1.0 / 6.0)
                            * als
                            * (1.0 - t
                                + n
                                + (1.0 / 20.0)
                                    * als
                                    * (5.0
                                        + t * (t - 18.0)
                                        + n * (14.0 - 58.0 * t)
                                        + (1.0 / 42.0)
                                            * als
                                            * (61.0 + t * (t * (179.0 - t) - 479.0)))));

                let u = y;
                let v = x;
                x = v * cos_rot + u * sin_rot;
                y = u * cos_rot - v * sin_rot;
                (x, y)
            }
            Proj::LambertConformalConic { e, n, f, r0 } => {
                let sinphi = lat.sin();
                let l = 0.5 * ((1.0 + sinphi) / (1.0 - sinphi)).ln()
                    - e / 2.0 * ((1.0 + e * sinphi) / (1.0 - e * sinphi)).ln();
                let r = f * (-n * l).exp();
                let gamma = n * lon;
                (r * gamma.sin(), r0 - r * gamma.cos())
            }
            Proj::EquidistantCylindrical {
                cos_standard_parallel,
            } => (lon * cos_standard_parallel, lat),
            Proj::Sinusoidal { e2, spherical, en } => {
                if *spherical {
                    (lon * lat.cos(), lat)
                } else {
                    let s = lat.sin();
                    (
                        lon * lat.cos() / (1.0 - e2 * s * s).sqrt(),
                        mlfn(lat, s, lat.cos(), en),
                    )
                }
            }
            Proj::CassiniSoldner {
                e2,
                ml0,
                spherical,
                en,
                ..
            } => {
                if *spherical {
                    let x = aasin(lat.cos() * lon.sin());
                    let y = (lat.tan()).atan2(lon.cos());
                    (x, y)
                } else {
                    let sinphi = lat.sin();
                    let cosphi = lat.cos();
                    let n = 1.0 / (1.0 - e2 * sinphi * sinphi).sqrt();
                    let tn = lat.tan();
                    let t = tn * tn;
                    let a1 = lon * cosphi;
                    let c = cosphi * cosphi * e2 / (1.0 - e2);
                    let a2 = a1 * a1;
                    let x = n
                        * a1
                        * (1.0 - a2 * t * (1.0 / 6.0 - (8.0 - t + 8.0 * c) * a2 * (1.0 / 120.0)));
                    let y = mlfn(lat, sinphi, cosphi, en) - ml0
                        + n * tn * a2 * (0.5 + (5.0 - t + 6.0 * c) * a2 * (1.0 / 24.0));
                    (x, y)
                }
            }
            Proj::PolarStereographic { k0, south_pole, e } => {
                let sinlat = lat.sin();
                let coslon = lon.cos();
                let sinlon = lon.sin();
                if *south_pole {
                    let rho = k0 * tsfn(-lat, -sinlat, *e);
                    (rho * sinlon, rho * coslon)
                } else {
                    let rho = k0 * tsfn(lat, sinlat, *e);
                    (rho * sinlon, -rho * coslon)
                }
            }
            Proj::DoubleStereographic {
                n, c, chi0, r, e, ..
            } => {
                let n_lambda = n * lon;
                let sinphi = lat.sin();
                let sa = (1.0 + sinphi) / (1.0 - sinphi);
                let sb = (1.0 - e * sinphi) / (1.0 + e * sinphi);
                let w = c * (sa * sb.powf(*e)).powf(*n);
                let chi = ((w - 1.0) / (w + 1.0)).asin();
                let b = 1.0 + chi.sin() * chi0.sin() + chi.cos() * chi0.cos() * n_lambda.cos();
                let x = 2.0 * r * chi.cos() * n_lambda.sin() / b;
                let y =
                    2.0 * r * (chi.sin() * chi0.cos() - chi.cos() * chi0.sin() * n_lambda.cos())
                        / b;
                (x, y)
            }
            Proj::SwissObliqueMercator {
                kr,
                alpha,
                b0,
                k,
                e,
            } => {
                let s = alpha * (PI / 4.0 + lat / 2.0).tan().ln()
                    - alpha * e / 2.0 * ((1.0 + e * lat.sin()) / (1.0 - e * lat.sin())).ln()
                    + k;
                let b = 2.0 * (s.exp().atan() - PI / 4.0);
                let l = alpha * lon;
                let lb = l.sin().atan2(b0.sin() * b.tan() + b0.cos() * l.cos());
                let bb = (b0.cos() * b.sin() - b0.sin() * b.cos() * l.cos()).asin();
                let y = kr * lb;
                let x = kr / 2.0 * ((1.0 + bb.sin()) / (1.0 - bb.sin())).ln();
                (y, x)
            }
            Proj::AlbersEqualArea {
                n,
                n2,
                c,
                rho0,
                e,
                e2,
                spherical,
                ..
            } => {
                let theta = n * lon;
                let mut rho = c - if *spherical {
                    n2 * lat.sin()
                } else {
                    n * qsfn(lat.sin(), *e, *e2, 1e-6)
                };
                if rho < 0.0 {
                    // JOSM asserts when this is below -EPSILON; clamp like the 0.0 branch.
                    rho = 0.0;
                }
                let rho = rho.sqrt() / n;
                (rho * theta.sin(), rho0 - rho * theta.cos())
            }
            Proj::LambertAzimuthalEqualArea {
                mode,
                sinb1,
                cosb1,
                xmf,
                ymf,
                qp,
                e,
                e2,
                ..
            } => {
                let coslam = lon.cos();
                let sinlam = lon.sin();
                let q = qsfn(lat.sin(), *e, *e2, 1e-7);
                let c;
                let mut x = 0.0;
                let mut y = 0.0;
                match mode {
                    LaeaMode::Oblique => {
                        let sinb = q / qp;
                        let cosb = (1.0 - sinb * sinb).sqrt();
                        c = 1.0 + sinb1 * sinb + cosb1 * cosb * coslam;
                        let b = (2.0 / c).sqrt();
                        y = ymf * b * (cosb1 * sinb - sinb1 * cosb * coslam);
                        x = xmf * b * cosb * sinlam;
                    }
                    LaeaMode::Equatorial => {
                        let sinb = q / qp;
                        let cosb = (1.0 - sinb * sinb).sqrt();
                        c = 1.0 + cosb * coslam;
                        let b = (2.0 / c).sqrt();
                        y = ymf * b * sinb;
                        x = xmf * b * cosb * sinlam;
                    }
                    LaeaMode::NorthPole => {
                        c = PI / 2.0 + lat;
                        let q = qp - q;
                        if q >= 0.0 {
                            let b = q.sqrt();
                            x = b * sinlam;
                            y = coslam * -b;
                        }
                    }
                    LaeaMode::SouthPole => {
                        c = lat - PI / 2.0;
                        let q = qp + q;
                        if q >= 0.0 {
                            let b = q.sqrt();
                            x = b * sinlam;
                            y = coslam * b;
                        }
                    }
                }
                if c.abs() < 1e-10 {
                    return (0.0, 0.0);
                }
                (x, y)
            }
            Proj::AzimuthalEquidistant {
                mode,
                sinph0,
                cosph0,
                mp,
                spherical,
                en,
                ..
            } => {
                if *spherical {
                    let x;
                    let mut y;
                    let sinphi = lat.sin();
                    let cosphi = lat.cos();
                    let coslam = lon.cos();
                    match mode {
                        AeqdMode::Equatorial => {
                            y = if *mode == AeqdMode::Equatorial {
                                cosphi * coslam
                            } else {
                                sinph0 * sinphi + cosph0 * cosphi * coslam
                            };
                            if (y.abs() - 1.0).abs() < 1e-14 {
                                if y < 0.0 {
                                    // JOSM throws JosmRuntimeException("TOLERANCE_ERROR").
                                    return (f64::NAN, f64::NAN);
                                }
                                x = 0.0;
                                y = 0.0;
                            } else {
                                y = y.acos();
                                y /= y.sin();
                                x = y * cosphi * lon.sin();
                                y *= if *mode == AeqdMode::Equatorial {
                                    sinphi
                                } else {
                                    cosph0 * sinphi - sinph0 * cosphi * coslam
                                };
                            }
                        }
                        AeqdMode::NorthPolar | AeqdMode::SouthPolar => {
                            let (lat, coslam2) = if *mode == AeqdMode::NorthPolar {
                                (-lat, -coslam)
                            } else {
                                (lat, coslam)
                            };
                            if (lat - PI / 2.0).abs() < 1e-10 {
                                return (f64::NAN, f64::NAN);
                            }
                            y = PI / 2.0 + lat;
                            x = y * lon.sin();
                            y *= coslam2;
                        }
                    }
                    (x, y)
                } else {
                    let mut x = 0.0;
                    let mut y = 0.0;
                    let mut coslam = lon.cos();
                    let cosphi = lat.cos();
                    let sinphi = lat.sin();
                    match mode {
                        AeqdMode::NorthPolar => {
                            coslam = -coslam;
                            let rho = (mp - mlfn(lat, sinphi, cosphi, en)).abs();
                            x = rho * lon.sin();
                            y = rho * coslam;
                        }
                        AeqdMode::SouthPolar => {
                            let rho = (mp - mlfn(lat, sinphi, cosphi, en)).abs();
                            x = rho * lon.sin();
                            y = rho * coslam;
                        }
                        AeqdMode::Equatorial => {
                            // The geodesic form is not implemented in the original.
                        }
                    }
                    (x, y)
                }
            }
            Proj::ObliqueMercator {
                b,
                g,
                arb,
                ab,
                v_pole_n,
                v_pole_s,
                sin_gamma0,
                cos_gamma0,
                sin_rot,
                cos_rot,
                uc,
                e,
                ..
            } => {
                let mut u;
                let v;
                if (lat.abs() - PI / 2.0).abs() > 1e-6 {
                    let q = g / tsfn(lat, lat.sin(), *e).powf(*b);
                    let temp = 1.0 / q;
                    let s = 0.5 * (q - temp);
                    let v2 = (b * lon).sin();
                    let u2 = (s * sin_gamma0 - v2 * cos_gamma0) / (0.5 * (q + temp));
                    if (u2.abs() - 1.0).abs() < 1e-6 {
                        v = 0.0;
                    } else {
                        v = 0.5 * arb * ((1.0 - u2) / (1.0 + u2)).ln();
                    }
                    let temp = (b * lon).cos();
                    if temp.abs() < 1e-10 {
                        u = ab * lon;
                    } else {
                        u = arb * (s * cos_gamma0 + v2 * sin_gamma0).atan2(temp);
                    }
                } else {
                    v = if lat > 0.0 { *v_pole_n } else { *v_pole_s };
                    u = arb * lat;
                }
                u -= uc;
                (v * cos_rot + u * sin_rot, u * cos_rot - v * sin_rot)
            }
        }
    }

    /// invproject(east', north') -> [latRad, lonRad].
    fn invproject(&self, east: f64, north: f64) -> (f64, f64) {
        match self {
            Proj::LonLat { a } => (to_radians(north * a), to_radians(east * a)),
            Proj::Mercator { e, spherical, .. } => {
                let lat = if *spherical {
                    PI / 2.0 - 2.0 * (-north).exp().atan()
                } else {
                    cphi2((-north).exp(), *e)
                };
                (lat, east)
            }
            Proj::TransverseMercator {
                e2,
                eb2,
                ml0,
                sin_rot,
                cos_rot,
                en,
            } => {
                let v = east * cos_rot - north * sin_rot;
                let u = north * cos_rot + east * sin_rot;
                let mut x = v;
                let mut y = u;

                let phi = inv_mlfn(ml0 + y, *e2, en);

                if phi.abs() >= PI / 2.0 {
                    y = if y < 0.0 { -(PI / 2.0) } else { PI / 2.0 };
                    x = 0.0;
                } else {
                    let sinphi = phi.sin();
                    let cosphi = phi.cos();
                    let mut t = if cosphi.abs() > 1e-6 {
                        sinphi / cosphi
                    } else {
                        0.0
                    };
                    let n = eb2 * cosphi * cosphi;
                    let mut con = 1.0 - e2 * sinphi * sinphi;
                    let d = x * con.sqrt();
                    con *= t;
                    t *= t;
                    let ds = d * d;

                    y = phi
                        - (con * ds / (1.0 - e2))
                            * (1.0 / 2.0)
                            * (1.0
                                - ds * (1.0 / 12.0)
                                    * (5.0 + t * (3.0 - 9.0 * n) + n * (1.0 - 4.0 * n)
                                        - ds * (1.0 / 30.0)
                                            * (61.0
                                                + t * (90.0 - 252.0 * n + 45.0 * t)
                                                + 46.0 * n
                                                - ds * (1.0 / 56.0)
                                                    * (1385.0
                                                        + t * (3633.0
                                                            + t * (4095.0 + 1575.0 * t))))));

                    x = d
                        * (1.0
                            - ds * (1.0 / 6.0)
                                * (1.0 + 2.0 * t + n
                                    - ds * (1.0 / 20.0)
                                        * (5.0 + t * (28.0 + 24.0 * t + 8.0 * n) + 6.0 * n
                                            - ds * (1.0 / 42.0)
                                                * (61.0
                                                    + t * (662.0 + t * (1320.0 + 720.0 * t))))))
                        / cosphi;
                }
                (y, x)
            }
            Proj::LambertConformalConic { e, n, f, r0 } => {
                let r = (east * east + (north - r0) * (north - r0)).sqrt();
                let gamma = (east / (r0 - north)).atan();
                let lambda = gamma / n;
                let lat_iso = (-1.0 / n) * (r / f).abs().ln();
                (ellipsoid_latitude(lat_iso, *e, 1e-12), lambda)
            }
            Proj::EquidistantCylindrical {
                cos_standard_parallel,
            } => (north, east / cos_standard_parallel),
            Proj::Sinusoidal { e2, spherical, en } => {
                if *spherical {
                    (north, east / north.cos())
                } else {
                    let phi = inv_mlfn(north, *e2, en);
                    let s = phi.abs();

                    let lambda = if (s - PI / 2.0).abs() < 1e-10 {
                        0.0
                    } else if s < PI / 2.0 {
                        let sinphi = phi.sin();
                        (east * (1.0 - e2 * sinphi * sinphi).sqrt() / phi.cos()) % PI
                    } else {
                        return (0.0, 0.0);
                    };
                    (phi, lambda)
                }
            }
            Proj::CassiniSoldner {
                e2,
                ml0,
                phi0,
                spherical,
                en,
            } => {
                if *spherical {
                    let dd = north + phi0;
                    let phi = aasin((dd * east.cos()).sin());
                    let lam = east.tan().atan2(dd.cos());
                    (phi, lam)
                } else {
                    let ph1 = inv_mlfn(ml0 + north, *e2, en);
                    let tn = ph1.tan();
                    let t = tn * tn;
                    let n0 = ph1.sin();
                    let mut r = 1.0 / (1.0 - e2 * n0 * n0);
                    let n = r.sqrt();
                    r *= (1.0 - e2) * n;
                    let dd = east / n;
                    let d2 = dd * dd;
                    let phi = ph1 - (n * tn / r) * d2 * (0.5 - (1.0 + 3.0 * t) * d2 * (1.0 / 24.0));
                    let lam = dd
                        * (1.0 + t * d2 * (-(1.0 / 3.0) + (1.0 + 3.0 * t) * d2 * (1.0 / 15.0)))
                        / ph1.cos();
                    (phi, lam)
                }
            }
            Proj::PolarStereographic { k0, south_pole, e } => {
                let rho = (east * east + north * north).sqrt();
                let y_in = if *south_pole { -north } else { north };
                let t = rho / k0;
                let halfe = e / 2.0;
                let mut phi0: f64 = 0.0;
                let mut lat = 0.0;
                let mut lon = 0.0;
                for _ in 0..=15 {
                    let esinphi = e * phi0.sin();
                    let phi = PI / 2.0
                        - 2.0 * (t * ((1.0 - esinphi) / (1.0 + esinphi)).powf(halfe)).atan();
                    if (phi - phi0).abs() < 1e-10 {
                        lon = if rho.abs() < 1e-8 {
                            0.0
                        } else {
                            east.atan2(-y_in)
                        };
                        lat = if *south_pole { -phi } else { phi };
                        break;
                    }
                    phi0 = phi;
                }
                (lat, lon)
            }
            Proj::DoubleStereographic {
                n,
                c,
                chi0,
                r,
                e,
                e2,
            } => {
                let g = 2.0 * r * (PI / 4.0 - chi0 / 2.0).tan();
                let h = 4.0 * r * chi0.tan() + g;
                let i = (east / (h + north)).atan();
                let j = (east / (g - north)).atan() - i;
                let chi = chi0 + 2.0 * ((north - east * (j / 2.0).tan()) / (2.0 * r)).atan();
                let lambda = (j + 2.0 * i) / n;
                let psi = 0.5 * ((1.0 + chi.sin()) / (c * (1.0 - chi.sin()))).ln() / n;
                let mut phiprev = -1000.0;
                let mut iteration = 0;
                let mut phi = 2.0 * psi.exp().atan() - PI / 2.0;
                while (phi - phiprev).abs() > 1e-12 {
                    iteration += 1;
                    if iteration > 10 {
                        break;
                    }
                    phiprev = phi;
                    let psii = (phi / 2.0 + PI / 4.0).tan().ln()
                        + e / 2.0 * ((1.0 - e * phi.sin()) / (1.0 + e * phi.sin())).ln();
                    phi -= (psii - psi) * phi.cos() * (1.0 - e2 * phi.sin().powi(2)) / (1.0 - e2);
                }
                (phi, lambda)
            }
            Proj::SwissObliqueMercator {
                kr,
                alpha,
                b0,
                k,
                e,
            } => {
                let lb = east / kr;
                let bb = 2.0 * ((north / kr).exp().atan() - PI / 4.0);
                let b = (b0.cos() * bb.sin() + b0.sin() * bb.cos() * lb.cos()).asin();
                let l = lb.sin().atan2(b0.cos() * lb.cos() - b0.sin() * bb.tan());
                let lambda = l / alpha;
                let mut phi = b;
                let mut prev_phi = -1000.0;
                for _ in 0..31 {
                    if (phi - prev_phi).abs() <= 1e-11 {
                        break;
                    }
                    prev_phi = phi;
                    let s = (1.0 / alpha) * ((PI / 4.0 + b / 2.0).tan().ln() - k)
                        + e * (PI / 4.0 + (e * phi.sin()).asin() / 2.0).tan().ln();
                    phi = 2.0 * s.exp().atan() - PI / 2.0;
                }
                (phi, lambda)
            }
            Proj::AlbersEqualArea {
                n,
                n2,
                c,
                rho0,
                ec,
                e,
                e2,
                spherical,
            } => {
                let mut x = east;
                let mut y = rho0 - north;
                let mut rho = (x * x + y * y).sqrt();
                let (phi, lambda);
                if rho > 1e-6 {
                    if *n < 0.0 {
                        rho = -rho;
                        x = -x;
                        y = -y;
                    }
                    lambda = x.atan2(y) / n;
                    let yy = rho * n;
                    phi = if *spherical {
                        aasin((c - yy * yy) / n2)
                    } else {
                        let q = (c - yy * yy) / n;
                        if q.abs() <= *ec {
                            aea_phi1(q, *e, *e2)
                        } else if q < 0.0 {
                            -PI / 2.0
                        } else {
                            PI / 2.0
                        }
                    };
                } else {
                    lambda = 0.0;
                    phi = if *n > 0.0 { PI / 2.0 } else { -PI / 2.0 };
                }
                (phi, lambda)
            }
            Proj::LambertAzimuthalEqualArea {
                mode,
                sinb1,
                cosb1,
                qp,
                dd,
                rq,
                apa,
                latitude_of_origin,
                ..
            } => match mode {
                LaeaMode::Equatorial | LaeaMode::Oblique => {
                    let mut x = east / dd;
                    let mut y = north * dd;
                    let rho = (x * x + y * y).sqrt();
                    let (phi, lambda);
                    if rho < 1e-10 {
                        lambda = 0.0;
                        phi = *latitude_of_origin;
                    } else {
                        let mut s_ce = 2.0 * (0.5 * rho / rq).asin();
                        let c_ce = s_ce.cos();
                        s_ce = s_ce.sin();
                        x *= s_ce;
                        let ab;
                        if *mode == LaeaMode::Oblique {
                            ab = c_ce * sinb1 + y * s_ce * cosb1 / rho;
                            y = rho * cosb1 * c_ce - y * sinb1 * s_ce;
                        } else {
                            ab = y * s_ce / rho;
                            y = rho * c_ce;
                        }
                        lambda = x.atan2(y);
                        phi = authlat(ab.asin(), apa);
                    }
                    (phi, lambda)
                }
                LaeaMode::NorthPole | LaeaMode::SouthPole => {
                    let y = if *mode == LaeaMode::NorthPole {
                        -north
                    } else {
                        north
                    };
                    let q = east * east + y * y;
                    let (phi, lambda);
                    if q == 0.0 {
                        lambda = 0.0;
                        phi = *latitude_of_origin;
                    } else {
                        let mut ab = 1.0 - q / qp;
                        if *mode == LaeaMode::SouthPole {
                            ab = -ab;
                        }
                        lambda = east.atan2(y);
                        phi = authlat(ab.asin(), apa);
                    }
                    (phi, lambda)
                }
            },
            Proj::AzimuthalEquidistant {
                mode,
                central_meridian,
                latitude_of_origin,
                sinph0,
                cosph0,
                mp,
                spherical,
                e2,
                en,
            } => {
                if *spherical {
                    let mut x = east;
                    let mut y = north;
                    let mut lambda = 0.0;
                    let mut phi = 0.0;
                    let c_rh = (x * x + y * y).sqrt();
                    if c_rh > PI {
                        if c_rh - 1e-10 > PI {
                            return (f64::NAN, f64::NAN);
                        }
                    } else if c_rh < 1e-10 {
                        phi = *latitude_of_origin;
                        lambda = 0.0;
                    } else {
                        match mode {
                            AeqdMode::Equatorial => {
                                let sinc = c_rh.sin();
                                let cosc = c_rh.cos();
                                if *mode == AeqdMode::Equatorial {
                                    phi = aasin(y * sinc / c_rh);
                                    x *= sinc;
                                    y = cosc * c_rh;
                                } else {
                                    phi = aasin(cosc * sinph0 + y * sinc * cosph0 / c_rh);
                                    y = (cosc - sinph0 * phi.sin()) * c_rh;
                                    x *= sinc * cosph0;
                                }
                                lambda = if y == 0.0 { 0.0 } else { x.atan2(y) };
                            }
                            AeqdMode::NorthPolar => {
                                phi = PI / 2.0 - c_rh;
                                lambda = x.atan2(-y);
                            }
                            AeqdMode::SouthPolar => {
                                phi = c_rh - PI / 2.0;
                                lambda = x.atan2(y);
                            }
                        }
                    }
                    (phi, lambda)
                } else {
                    let x = east;
                    let y = north;
                    let mut lambda = 0.0;
                    let mut phi = 0.0;
                    let c = (x * x + y * y).sqrt();
                    if c < 1e-10 {
                        phi = *latitude_of_origin;
                        lambda = 0.0;
                    } else {
                        match mode {
                            AeqdMode::Equatorial => {
                                lambda -= central_meridian;
                            }
                            AeqdMode::NorthPolar | AeqdMode::SouthPolar => {
                                phi = inv_mlfn(
                                    if *mode == AeqdMode::NorthPolar {
                                        mp - c
                                    } else {
                                        mp + c
                                    },
                                    *e2,
                                    en,
                                );
                                lambda =
                                    x.atan2(if *mode == AeqdMode::NorthPolar { -y } else { y });
                            }
                        }
                    }
                    (phi, lambda)
                }
            }
            Proj::ObliqueMercator {
                b,
                g,
                bra,
                sin_gamma0,
                cos_gamma0,
                sin_rot,
                cos_rot,
                uc,
                e,
                ..
            } => {
                let v = east * cos_rot - north * sin_rot;
                let u = north * cos_rot + east * sin_rot + uc;
                let qp = (-bra * v).exp();
                let temp = 1.0 / qp;
                let sp = 0.5 * (qp - temp);
                let vp = (bra * u).sin();
                let up = (vp * cos_gamma0 + sp * sin_gamma0) / (0.5 * (qp + temp));
                if (up.abs() - 1.0).abs() < 1e-6 {
                    (if up < 0.0 { -PI / 2.0 } else { PI / 2.0 }, 0.0)
                } else {
                    (
                        cphi2((g / ((1.0 + up) / (1.0 - up)).sqrt()).powf(1.0 / b), *e),
                        -(sp * cos_gamma0 - vp * sin_gamma0).atan2((bra * u).cos()) / b,
                    )
                }
            }
        }
    }

    fn is_geographic(&self) -> bool {
        matches!(self, Proj::LonLat { .. })
    }
}

/// `AbstractProj.aasin`: asin clamped to the output range instead of NaN.
fn aasin(v: f64) -> f64 {
    let av = v.abs();
    if av >= 1.0 {
        if v < 0.0 { -PI / 2.0 } else { PI / 2.0 }
    } else {
        v.asin()
    }
}

/// `AbstractProj.msfn`: `c / sqrt(1 - s² e²)`.
fn msfn(s: f64, c: f64, e2: f64) -> f64 {
    c / (1.0 - s * s * e2).sqrt()
}

/// `tsfn(lat, sin(lat))` from AbstractProj.
fn tsfn(lat: f64, sin_lat: f64, e: f64) -> f64 {
    let sin_lat = sin_lat * e;
    (0.5 * (PI / 2.0 - lat)).tan() / ((1.0 - sin_lat) / (1.0 + sin_lat)).powf(0.5 * e)
}

/// `cphi2(ts)` from AbstractProj: latitude from a Mercator isometric value.
fn cphi2(ts: f64, e: f64) -> f64 {
    if ts.is_nan() {
        return f64::NAN;
    }
    let eccnth = 0.5 * e;
    let mut phi = PI / 2.0 - 2.0 * ts.atan();
    for _ in 0..15 {
        let con = e * phi.sin();
        let dphi = PI / 2.0 - 2.0 * (ts * ((1.0 - con) / (1.0 + con)).powf(eccnth)).atan() - phi;
        phi += dphi;
        if dphi.abs() <= 1e-10 {
            return phi;
        }
    }
    // JOSM throws IllegalStateException here; not reachable for the recorded cases.
    phi
}

/// `Ellipsoid.latitude(latIso, e, epsilon)`: latitude from the isometric latitude.
fn ellipsoid_latitude(lat_iso: f64, e: f64, epsilon: f64) -> f64 {
    let lat0 = 2.0 * lat_iso.exp().atan() - PI / 2.0;
    let mut lati = lat0;
    let mut lati1 = 1.0;
    while (lati1 - lati).abs() >= epsilon {
        lati = lati1;
        let v1 = 1.0 + e * lati.sin();
        let v2 = 1.0 - e * lati.sin();
        lati1 = 2.0 * ((v1 / v2).powf(e / 2.0) * lat_iso.exp()).atan() - PI / 2.0;
    }
    lati1
}

// ---------------------------------------------------------------------------
// Meridian distance (AbstractProj.mlfn / invMlfn), used by Transverse Mercator.
// ---------------------------------------------------------------------------

const MLFN_TOL: f64 = 1e-11;
const MAXIMUM_ITERATIONS: usize = 15;

/// The `en0`..`en4` constants of `AbstractProj`, from the squared eccentricity.
fn mlfn_constants(e2: f64) -> [f64; 5] {
    let c02 = 0.25;
    let c04 = 4.6875e-02;
    let c06 = 1.953125e-02;
    let c08 = 1.068_115_234_375e-02;
    let c22 = 0.75;
    let c44 = 4.6875e-01;
    let c46 = 1.302_083_333_333_33e-02;
    let c48 = 7.120_768_229_166_67e-03;
    let c66 = 3.645_833_333_333_33e-01;
    let c68 = 5.696_614_583_333_33e-03;
    let c88 = 3.076_171_875e-01;
    let en0 = 1.0 - e2 * (c02 + e2 * (c04 + e2 * (c06 + e2 * c08)));
    let en1 = e2 * (c22 - e2 * (c04 + e2 * (c06 + e2 * c08)));
    let mut t = e2 * e2;
    let en2 = t * (c44 - e2 * (c46 + e2 * c48));
    t *= e2;
    let en3 = t * (c66 - e2 * c68);
    let en4 = t * e2 * c88;
    [en0, en1, en2, en3, en4]
}

/// `AbstractProj.mlfn`: meridian distance for a latitude.
fn mlfn(phi: f64, mut sphi: f64, mut cphi: f64, en: &[f64; 5]) -> f64 {
    cphi *= sphi;
    sphi *= sphi;
    en[0] * phi - cphi * (en[1] + sphi * (en[2] + sphi * (en[3] + sphi * en[4])))
}

/// `AbstractProj.invMlfn`: latitude from a meridian distance.
fn inv_mlfn(arg: f64, e2: f64, en: &[f64; 5]) -> f64 {
    let k = 1.0 / (1.0 - e2);
    let mut phi = arg;
    for _ in 0..MAXIMUM_ITERATIONS {
        let s = phi.sin();
        let mut t = 1.0 - e2 * s * s;
        t = (mlfn(phi, s, phi.cos(), en) - arg) * (t * t.sqrt()) * k;
        phi -= t;
        if t.abs() < MLFN_TOL {
            return phi;
        }
    }
    // JOSM throws IllegalStateException("Too many iterations"); keep the best value.
    phi
}

pub struct Projection {
    ellps_a: f64,
    proj: Proj,
    datum: Datum,
    x0: f64,
    y0: f64,
    lon0: f64,
    pm: f64,
    k0: f64,
    to_meter: f64,
}

impl Projection {
    pub fn latlon2east_north(&self, lat: f64, lon: f64) -> (f64, f64) {
        let (lat, lon) = self.datum.local_coords(lat, lon);
        let (e, n) = self.proj.project(
            to_radians(lat),
            to_radians(normalize_lon(lon - self.lon0 - self.pm)),
        );
        (
            (self.ellps_a * self.k0 * e + self.x0) / self.to_meter,
            (self.ellps_a * self.k0 * n + self.y0) / self.to_meter,
        )
    }

    pub fn east_north2latlon(&self, east: f64, north: f64) -> (f64, f64) {
        let (lat_rad, lon_rad) = self.proj.invproject(
            (east * self.to_meter - self.x0) / self.ellps_a / self.k0,
            (north * self.to_meter - self.y0) / self.ellps_a / self.k0,
        );
        let lon = to_degrees(lon_rad) + self.lon0 + self.pm;
        self.datum.to_wgs84(to_degrees(lat_rad), normalize_lon(lon))
    }

    pub fn is_geographic(&self) -> bool {
        self.proj.is_geographic()
    }
}

/// The CLI's coordinate parser: `LatLonParser.parseCoordinate`, with its error message.
pub fn parse_coordinate_cli(s: &str) -> Result<f64, String> {
    parse_coordinate(s).map_err(|_| format!("Unable to parse as coordinate value: '{s}'"))
}

/// The CLI's number parser: `Double.parseDouble`, with its error message.
pub fn parse_double_cli(s: &str) -> Result<f64, String> {
    s.parse::<f64>()
        .map_err(|_| format!("Unable to parse number '{s}'"))
}

fn parse_double_units(s: &str, name: &str) -> Result<f64, String> {
    s.parse::<f64>()
        .map_err(|_| format!("Unable to parse value '{s}' of parameter '{name}' as number."))
}

fn parse_angle(s: &str, name: &str) -> Result<f64, String> {
    parse_coordinate(s).map_err(|_| {
        format!("Unable to parse value '{s}' of parameter '{name}' as coordinate value.")
    })
}

/// The DMS coordinate parser: the `conversion-rs` port of `LatLonParser.parseCoordinate`.
fn parse_coordinate(angle_str: &str) -> Result<f64, ()> {
    conversion_rs::port::parse_coordinate(angle_str.to_string()).map_err(|_| ())
}

/// The Web Mercator projection the validator keeps reusing. Building one parses the
/// parameter list and resolves the EPSG definition, which is milliseconds; a validation
/// run asks for it thousands of times, so keep the first one.
pub fn web_mercator() -> &'static Projection {
    static PROJECTION: OnceLock<Projection> = OnceLock::new();
    PROJECTION.get_or_init(|| build_projection("+init=epsg:3857").expect("EPSG:3857 projection"))
}

/// Builds a `Projection` from a `+proj=…` string (CustomProjection.update).
pub fn build_projection(pref: &str) -> Result<Projection, String> {
    let parameters = parse_parameter_list(pref, false)?;
    let parameters = resolve_inits(parameters, false)?;

    // Ellipsoid.
    let mut ellps = if let Some(code) = parameters.get("ellps").and_then(|v| v.clone()) {
        Some(ellipsoid_by_id(&code).ok_or_else(|| format!("Ellipsoid '{code}' not supported."))?)
    } else if let Some(a) = parameters.get("a").and_then(|v| v.clone()) {
        let a = parse_double_units(&a, "a")?;
        if let Some(es) = parameters.get("es").and_then(|v| v.clone()) {
            let es = parse_double_units(&es, "es")?;
            Some(Ellipsoid {
                a,
                e2: es,
                e: es.sqrt(),
                spherical: es == 0.0,
                wgs84: false,
            })
        } else if let Some(rf) = parameters.get("rf").and_then(|v| v.clone()) {
            let rf = parse_double_units(&rf, "rf")?;
            Some(Ellipsoid::create_arf(a, rf))
        } else if let Some(f) = parameters.get("f").and_then(|v| v.clone()) {
            let f = parse_double_units(&f, "f")?;
            let e2 = f * (2.0 - f);
            Some(Ellipsoid {
                a,
                e2,
                e: e2.sqrt(),
                spherical: f == 0.0,
                wgs84: false,
            })
        } else if let Some(b) = parameters.get("b").and_then(|v| v.clone()) {
            let b = parse_double_units(&b, "b")?;
            Some(Ellipsoid::create_ab(a, b))
        } else {
            return Err("Combination of ellipsoid parameters is not supported.".to_string());
        }
    } else if ["a", "es", "rf", "f", "b"]
        .iter()
        .any(|k| parameters.contains_key(*k))
    {
        return Err("Combination of ellipsoid parameters is not supported.".to_string());
    } else {
        None
    };

    // Datum.
    let datum_id = parameters.get("datum").and_then(|v| v.clone());
    if let Some(id) = &datum_id
        && datum_definition(id).is_none()
    {
        return Err(format!("Unknown datum identifier: '{id}'"));
    }
    let nadgrids = parameters.get("nadgrids").and_then(|v| v.clone());
    let towgs84 = parameters.get("towgs84").and_then(|v| v.clone());
    if ellps.is_none() {
        if datum_id.is_none() && parameters.contains_key("no_defs") {
            return Err("Ellipsoid required (+ellps=* or +a=*, +b=*)".to_string());
        }
        ellps = Some(match &datum_id {
            Some(id) => datum_definition(id).expect("checked above").1,
            None => Ellipsoid::wgs84(),
        });
    }
    let ellps = ellps.expect("ellipsoid set");
    let mut datum = match &datum_id {
        Some(id) => datum_definition(id).expect("checked above").0,
        None => Datum::Null,
    };
    if let Some(nad) = &nadgrids {
        let nad = nad.strip_prefix('@').unwrap_or(nad);
        if nad != "null" {
            return Err(format!(
                "Grid shift file '{nad}' for option +nadgrids not supported."
            ));
        }
        datum = Datum::Null;
    }
    if let Some(towgs84) = &towgs84 {
        let towgs84_datum = parse_towgs84(towgs84, ellps)?;
        // +datum has priority over +towgs84=0,0,0[,0,0,0,0].
        if datum_id.is_none() || towgs84_datum.is_three_or_seven() {
            datum = towgs84_datum;
        }
    }

    // Projection.
    let id = parameters
        .get("proj")
        .and_then(|v| v.clone())
        .ok_or_else(|| "Projection required (+proj=*)".to_string())?;
    let id = if id == "utm" { "tmerc" } else { id.as_str() };

    let proj = match id {
        "lonlat" | "latlong" => Proj::LonLat { a: ellps.a },
        "merc" => {
            let mut scale_factor = 1.0;
            if let Some(lat_ts) = parameters.get("lat_ts").and_then(|v| v.clone()) {
                let sp = to_radians(parse_angle(&lat_ts, "lat_ts")?);
                if ellps.spherical {
                    scale_factor *= sp.cos();
                } else {
                    scale_factor *= sp.cos() / (1.0 - ellps.e2 * sp.sin() * sp.sin()).sqrt();
                }
            }
            if let Some(lat0) = parameters.get("lat_0").and_then(|v| v.clone()) {
                let lat0 = to_radians(parse_angle(&lat0, "lat_0")?);
                let sin_phi = lat0.sin();
                scale_factor *= lat0.cos() / (1.0 - ellps.e2 * sin_phi * sin_phi).sqrt();
            }
            Proj::Mercator {
                e: ellps.e,
                spherical: ellps.spherical,
                scale_factor,
            }
        }
        "tmerc" => {
            let lat0 = match parameters.get("lat_0").and_then(|v| v.clone()) {
                Some(s) => to_radians(parse_angle(&s, "lat_0")?),
                None => 0.0,
            };
            let gamma = match parameters.get("gamma").and_then(|v| v.clone()) {
                Some(s) => to_radians(parse_angle(&s, "gamma")?),
                None => 0.0,
            };
            let en = mlfn_constants(ellps.e2);
            Proj::TransverseMercator {
                e2: ellps.e2,
                eb2: ellps.e2 / (1.0 - ellps.e2),
                ml0: mlfn(lat0, lat0.sin(), lat0.cos(), &en),
                sin_rot: gamma.sin(),
                cos_rot: gamma.cos(),
                en,
            }
        }
        "lcc" => {
            let lat0 = parameters
                .get("lat_0")
                .and_then(|v| v.clone())
                .ok_or_else(|| "Parameter 'lat_0' required.".to_string())?;
            let lat0 = to_radians(parse_angle(&lat0, "lat_0")?);
            let e = ellps.e;
            let e2 = ellps.e2;
            let msfn = |lat: f64| lat.cos() / (1.0 - e2 * lat.sin() * lat.sin()).sqrt();
            let (n, f, r0);
            let lat1 = parameters.get("lat_1").and_then(|v| v.clone());
            let lat2 = parameters.get("lat_2").and_then(|v| v.clone());
            if let (Some(lat1), Some(lat2)) = (lat1, lat2) {
                let lat1 = to_radians(parse_angle(&lat1, "lat_1")?);
                let lat2 = to_radians(parse_angle(&lat2, "lat_2")?);
                let m1 = msfn(lat1);
                let m2 = msfn(lat2);
                let t0 = tsfn(lat0, lat0.sin(), e);
                let t1 = tsfn(lat1, lat1.sin(), e);
                let t2 = tsfn(lat2, lat2.sin(), e);
                n = (m1 / m2).ln() / (t1 / t2).ln();
                f = m1 * t1.powf(-n) / n;
                r0 = f * t0.powf(n);
            } else {
                let m0 = msfn(lat0);
                let t0 = tsfn(lat0, lat0.sin(), e);
                n = lat0.sin();
                f = m0 * t0.powf(-n) / n;
                r0 = f * t0.powf(n);
            }
            Proj::LambertConformalConic { e, n, f, r0 }
        }
        "eqc" => {
            let cos_standard_parallel = match parameters.get("lat_ts").and_then(|v| v.clone()) {
                Some(s) => to_radians(parse_angle(&s, "lat_ts")?.abs()).cos(),
                None => 1.0,
            };
            Proj::EquidistantCylindrical {
                cos_standard_parallel,
            }
        }
        "sinu" => Proj::Sinusoidal {
            e2: ellps.e2,
            spherical: ellps.spherical,
            en: mlfn_constants(ellps.e2),
        },
        "cass" => {
            let lat0 = parameters
                .get("lat_0")
                .and_then(|v| v.clone())
                .ok_or_else(|| "Parameter 'lat_0' required.".to_string())?;
            let lat0 = to_radians(parse_angle(&lat0, "lat_0")?);
            let en = mlfn_constants(ellps.e2);
            Proj::CassiniSoldner {
                e2: ellps.e2,
                ml0: mlfn(lat0, lat0.sin(), lat0.cos(), &en),
                phi0: lat0,
                spherical: ellps.spherical,
                en,
            }
        }
        "stere" => {
            let lat0 = parameters
                .get("lat_0")
                .and_then(|v| v.clone())
                .ok_or_else(|| "Parameter 'lat_0' required.".to_string())?;
            let lat0 = parse_angle(&lat0, "lat_0")?;
            if lat0 != 90.0 && lat0 != -90.0 {
                return Err("Polar Stereographic: Parameter 'lat_0' must be 90 or -90.".to_string());
            }
            let latitude_true_scale = match parameters.get("lat_ts").and_then(|v| v.clone()) {
                Some(s) => to_radians(parse_angle(&s, "lat_ts")?),
                None => {
                    if lat0 < 0.0 {
                        -PI / 2.0
                    } else {
                        PI / 2.0
                    }
                }
            };
            let south_pole = latitude_true_scale < 0.0;
            let lts_abs = latitude_true_scale.abs();
            let k0 = if (lts_abs - PI / 2.0).abs() >= 1e-8 {
                let s = lts_abs.sin();
                msfn(s, lts_abs.cos(), ellps.e2) / tsfn(lts_abs, s, ellps.e)
            } else {
                2.0 / ((1.0 + ellps.e).powf(1.0 + ellps.e) * (1.0 - ellps.e).powf(1.0 - ellps.e))
                    .sqrt()
            };
            Proj::PolarStereographic {
                k0,
                south_pole,
                e: ellps.e,
            }
        }
        "sterea" => {
            let lat0 = parameters
                .get("lat_0")
                .and_then(|v| v.clone())
                .ok_or_else(|| "Parameter 'lat_0' required.".to_string())?;
            let phi0 = to_radians(parse_angle(&lat0, "lat_0")?);
            let e2 = ellps.e2;
            let e = ellps.e;
            let eb2 = e2 / (1.0 - e2);
            let r = (1.0 - e2).sqrt() / (1.0 - e2 * phi0.sin().powi(2));
            let n = (1.0 + eb2 * phi0.cos().powi(4)).sqrt();
            let s1 = (1.0 + phi0.sin()) / (1.0 - phi0.sin());
            let s2 = (1.0 - e * phi0.sin()) / (1.0 + e * phi0.sin());
            let w1 = (s1 * s2.powf(e)).powf(n);
            let sinchi00 = (w1 - 1.0) / (w1 + 1.0);
            let c = (n + phi0.sin()) * (1.0 - sinchi00) / ((n - phi0.sin()) * (1.0 + sinchi00));
            let w2 = c * w1;
            let chi0 = ((w2 - 1.0) / (w2 + 1.0)).asin();
            Proj::DoubleStereographic {
                n,
                c,
                chi0,
                r,
                e,
                e2,
            }
        }
        "somerc" => {
            let lat0 = parameters
                .get("lat_0")
                .and_then(|v| v.clone())
                .ok_or_else(|| "Parameter 'lat_0' required.".to_string())?;
            let phi0 = to_radians(parse_angle(&lat0, "lat_0")?);
            let e2 = ellps.e2;
            let e = ellps.e;
            let eb2 = e2 / (1.0 - e2);
            let kr = (1.0 - e2).sqrt() / (1.0 - e2 * phi0.sin().powi(2));
            let alpha = (1.0 + eb2 * phi0.cos().powi(4)).sqrt();
            let b0 = (phi0.sin() / alpha).asin();
            let k = (PI / 4.0 + b0 / 2.0).tan().ln() - alpha * (PI / 4.0 + phi0 / 2.0).tan().ln()
                + alpha * e / 2.0 * ((1.0 + e * phi0.sin()) / (1.0 - e * phi0.sin())).ln();
            Proj::SwissObliqueMercator {
                kr,
                alpha,
                b0,
                k,
                e,
            }
        }
        "aea" => {
            let lat0 = parameters
                .get("lat_0")
                .and_then(|v| v.clone())
                .ok_or_else(|| "Parameter 'lat_0' required.".to_string())?;
            let lat1 = parameters
                .get("lat_1")
                .and_then(|v| v.clone())
                .ok_or_else(|| "Parameter 'lat_1' required.".to_string())?;
            let lat0 = to_radians(parse_angle(&lat0, "lat_0")?);
            let phi1 = to_radians(parse_angle(&lat1, "lat_1")?);
            let phi2 = match parameters.get("lat_2").and_then(|v| v.clone()) {
                Some(s) => to_radians(parse_angle(&s, "lat_2")?),
                None => phi1,
            };
            if (phi1 + phi2).abs() < 1e-6 {
                return Err("standard parallels are opposite".to_string());
            }
            let e = ellps.e;
            let e2 = ellps.e2;
            let mut sinphi = phi1.sin();
            let mut cosphi = phi1.cos();
            let mut n = sinphi;
            let secant = (phi1 - phi2).abs() >= 1e-6;
            let m1 = msfn(sinphi, cosphi, e2);
            let q1 = qsfn(sinphi, e, e2, 1e-6);
            if secant {
                sinphi = phi2.sin();
                cosphi = phi2.cos();
                let m2 = msfn(sinphi, cosphi, e2);
                let q2 = qsfn(sinphi, e, e2, 1e-6);
                n = (m1 * m1 - m2 * m2) / (q2 - q1);
            }
            let c = m1 * m1 + n * q1;
            let rho0 = (c - n * qsfn(lat0.sin(), e, e2, 1e-6)).sqrt() / n;
            let ec = 1.0 - 0.5 * (1.0 - e2) * ((1.0 - e) / (1.0 + e)).ln() / e;
            Proj::AlbersEqualArea {
                n,
                n2: n * n,
                c,
                rho0,
                ec,
                e,
                e2,
                spherical: ellps.spherical,
            }
        }
        "laea" => {
            let lat0 = parameters
                .get("lat_0")
                .and_then(|v| v.clone())
                .ok_or_else(|| "Parameter 'lat_0' required.".to_string())?;
            let latitude_of_origin = to_radians(parse_angle(&lat0, "lat_0")?);
            let e = ellps.e;
            let e2 = ellps.e2;
            let t = latitude_of_origin.abs();
            let mode = if (t - PI / 2.0).abs() < 1e-10 {
                if latitude_of_origin < 0.0 {
                    LaeaMode::SouthPole
                } else {
                    LaeaMode::NorthPole
                }
            } else if t < 1e-10 {
                LaeaMode::Equatorial
            } else {
                LaeaMode::Oblique
            };
            let es2 = e2 * e2;
            let es3 = e2 * es2;
            let apa = [
                1.02579365079365e-01 * es3 + 1.72222222222222e-01 * es2 + 3.33333333333333e-01 * e2,
                6.64021164021164e-02 * es3 + 6.38888888888889e-02 * es2,
                1.64150129421915e-02 * es3,
            ];
            let qp = qsfn(1.0, e, e2, 1e-7);
            let rq = (0.5 * qp).sqrt();
            let sinphi = latitude_of_origin.sin();
            let sinb1 = qsfn(sinphi, e, e2, 1e-7) / qp;
            let cosb1 = (1.0 - sinb1 * sinb1).sqrt();
            let (dd, xmf, ymf) = match mode {
                LaeaMode::NorthPole | LaeaMode::SouthPole => (1.0, rq, rq),
                LaeaMode::Equatorial => (1.0 / rq, 1.0, 0.5 * qp),
                LaeaMode::Oblique => {
                    let dd = latitude_of_origin.cos()
                        / ((1.0 - e2 * sinphi * sinphi).sqrt() * rq * cosb1);
                    (dd, rq * dd, rq / dd)
                }
            };
            Proj::LambertAzimuthalEqualArea {
                mode,
                sinb1,
                cosb1,
                xmf,
                ymf,
                qp,
                dd,
                rq,
                apa,
                latitude_of_origin,
                e,
                e2,
            }
        }
        "aeqd" => {
            let lon0 = parameters
                .get("lon_0")
                .and_then(|v| v.clone())
                .ok_or_else(|| "Parameter 'lon_0' required.".to_string())?;
            let lat0 = parameters
                .get("lat_0")
                .and_then(|v| v.clone())
                .ok_or_else(|| "Parameter 'lat_0' required.".to_string())?;
            let central_meridian = to_radians(parse_angle(&lon0, "lon_0")?);
            let latitude_of_origin = to_radians(parse_angle(&lat0, "lat_0")?);
            let en = mlfn_constants(ellps.e2);
            let (mode, mp, sinph0, cosph0);
            if (latitude_of_origin - PI / 2.0).abs() < 1e-10 {
                mode = AeqdMode::NorthPolar;
                mp = mlfn(PI / 2.0, 1.0, 0.0, &en);
                sinph0 = 1.0;
                cosph0 = 0.0;
            } else if (latitude_of_origin + PI / 2.0).abs() < 1e-10 {
                mode = AeqdMode::SouthPolar;
                mp = mlfn(-PI / 2.0, -1.0, 0.0, &en);
                sinph0 = -1.0;
                cosph0 = 0.0;
            } else if latitude_of_origin.abs() < 1e-10 {
                return Err("Equatorial AzimuthalEquidistant not yet supported".to_string());
            } else {
                return Err("Oblique AzimuthalEquidistant not yet supported".to_string());
            }
            Proj::AzimuthalEquidistant {
                mode,
                central_meridian,
                latitude_of_origin,
                sinph0,
                cosph0,
                mp,
                spherical: ellps.spherical,
                e2: ellps.e2,
                en,
            }
        }
        "omerc" => {
            let e = ellps.e;
            let e2 = ellps.e2;
            let two_point = parameters.get("alpha").and_then(|v| v.clone()).is_none();
            let lat_center = match parameters.get("lat_0").and_then(|v| v.clone()) {
                Some(s) => to_radians(parse_angle(&s, "lat_0")?),
                None => 0.0,
            };
            let com = (1.0 - e2).sqrt();
            let sinph0 = lat_center.sin();
            let cosph0 = lat_center.cos();
            let con = 1.0 - e2 * sinph0 * sinph0;
            let mut temp = cosph0 * cosph0;
            let b = (1.0 + e2 * (temp * temp) / (1.0 - e2)).sqrt();
            let a = b * com / con;
            let d = b * com / (cosph0 * con.sqrt());
            let mut f = d * d - 1.0;
            if f < 0.0 {
                f = 0.0;
            } else {
                f = f.sqrt();
                if lat_center < 0.0 {
                    f = -f;
                }
            }
            f += d;
            let g = f * tsfn(lat_center, sinph0, e).powf(b);

            let gamma0;
            let rectified_grid_angle;
            let azimuth;
            let central_meridian;
            let mut lon_center: Option<f64> = None;
            if two_point {
                let lon1 = parameters
                    .get("lon_1")
                    .and_then(|v| v.clone())
                    .ok_or_else(|| "Parameter 'lon_1' required.".to_string())?;
                let lat1 = parameters
                    .get("lat_1")
                    .and_then(|v| v.clone())
                    .ok_or_else(|| "Parameter 'lat_1' required.".to_string())?;
                let lon2 = parameters
                    .get("lon_2")
                    .and_then(|v| v.clone())
                    .ok_or_else(|| "Parameter 'lon_2' required.".to_string())?;
                let lat2 = parameters
                    .get("lat_2")
                    .and_then(|v| v.clone())
                    .ok_or_else(|| "Parameter 'lat_2' required.".to_string())?;
                let lon1 = to_radians(parse_angle(&lon1, "lon_1")?);
                let lat1 = to_radians(parse_angle(&lat1, "lat_1")?);
                let mut lon2 = to_radians(parse_angle(&lon2, "lon_2")?);
                let lat2 = to_radians(parse_angle(&lat2, "lat_2")?);
                if (lat1 - lat2).abs() <= 1e-6
                    || lat1.abs() <= 1e-6
                    || (lat1.abs() - PI / 2.0).abs() <= 1e-6
                    || (lat_center.abs() - PI / 2.0).abs() <= 1e-6
                    || (lat2.abs() - PI / 2.0).abs() <= 1e-6
                {
                    return Err(
                        "Unsuitable parameters 'lat_1' and 'lat_2' for two point method."
                            .to_string(),
                    );
                }
                let h = tsfn(lat1, lat1.sin(), e).powf(b);
                let l = tsfn(lat2, lat2.sin(), e).powf(b);
                let fp = g / h;
                let p = (l - h) / (l + h);
                let mut j = g * g;
                j = (j - l * h) / (j + l * h);
                let diff = lon1 - lon2;
                if diff < -PI {
                    lon2 -= 2.0 * PI;
                } else if diff > PI {
                    lon2 += 2.0 * PI;
                }
                central_meridian = normalize_lon_rad(
                    0.5 * (lon1 + lon2) - (j * (0.5 * b * (lon1 - lon2)).tan() / p).atan() / b,
                );
                gamma0 = (2.0 * (b * normalize_lon_rad(lon1 - central_meridian)).sin()
                    / (fp - 1.0 / fp))
                    .atan();
                azimuth = (d * gamma0.sin()).asin();
                rectified_grid_angle = azimuth;
            } else {
                let lonc = parameters
                    .get("lonc")
                    .and_then(|v| v.clone())
                    .ok_or_else(|| "Parameter 'lonc' required.".to_string())?;
                if !parameters.contains_key("lat_0") {
                    return Err("Parameter 'lat_0' required.".to_string());
                }
                let alpha = parameters
                    .get("alpha")
                    .and_then(|v| v.clone())
                    .ok_or_else(|| "Parameter 'alpha' required.".to_string())?;
                let lc = to_radians(parse_angle(&lonc, "lonc")?);
                lon_center = Some(lc);
                azimuth = to_radians(parse_angle(&alpha, "alpha")?);
                if (azimuth > -1.5 * PI && azimuth < -0.5 * PI)
                    || (azimuth > 0.5 * PI && azimuth < 1.5 * PI)
                {
                    return Err(format!("Illegal value for parameter 'alpha': {alpha}"));
                }
                rectified_grid_angle = match parameters.get("gamma").and_then(|v| v.clone()) {
                    Some(s) => to_radians(parse_angle(&s, "gamma")?),
                    None => azimuth,
                };
                gamma0 = (azimuth.sin() / d).asin();
                temp = 0.5 * (f - 1.0 / f) * gamma0.tan();
                if temp.abs() > 1.0 {
                    if (temp.abs() - 1.0).abs() > 1e-6 {
                        return Err("error in initialization".to_string());
                    }
                    temp = if temp > 0.0 { 1.0 } else { -1.0 };
                }
                central_meridian = lc - temp.asin() / b;
            }

            let singamma0 = gamma0.sin();
            let cosgamma0 = gamma0.cos();
            let sinrot = rectified_grid_angle.sin();
            let cosrot = rectified_grid_angle.cos();
            let arb = a / b;
            let ab = a * b;
            let bra = b / a;
            let v_pole_n = arb * (0.5 * (PI / 2.0 - gamma0)).tan().ln();
            let v_pole_s = arb * (0.5 * (PI / 2.0 + gamma0)).tan().ln();
            let hotine = parameters.contains_key("no_off") || parameters.contains_key("no_uoff");
            let uc = if hotine {
                0.0
            } else if (azimuth.abs() - PI / 2.0).abs() < 1e-10 {
                match lon_center {
                    Some(lc) => a * (lc - central_meridian),
                    None => return Err("assertion error".to_string()),
                }
            } else {
                let mut uc = (arb * ((d * d - 1.0).sqrt()).atan2(azimuth.cos())).abs();
                if lat_center < 0.0 {
                    uc = -uc;
                }
                uc
            };
            Proj::ObliqueMercator {
                b,
                g,
                arb,
                ab,
                bra,
                v_pole_n,
                v_pole_s,
                sin_gamma0: singamma0,
                cos_gamma0: cosgamma0,
                sin_rot: sinrot,
                cos_rot: cosrot,
                uc,
                central_meridian,
                e,
            }
        }
        other => return Err(format!("Unknown projection identifier: '{other}'")),
    };

    // "utm" is a shortcut for a set of parameters (CustomProjection.update).
    let is_utm = parameters.get("proj").and_then(|v| v.clone()).as_deref() == Some("utm");
    let mut lon0 = 0.0;
    let mut k0 = 1.0;
    let mut x0 = 0.0;
    let mut y0 = 0.0;
    if is_utm {
        let zone = parameters
            .get("zone")
            .and_then(|v| v.clone())
            .ok_or_else(|| {
                "UTM projection ('+proj=utm') requires '+zone=...' parameter.".to_string()
            })?;
        let zone: i32 = zone.parse().unwrap_or(0);
        if !(1..=60).contains(&zone) {
            return Err(
                "Expected integer value in range 1-60 for '+zone=...' parameter.".to_string(),
            );
        }
        lon0 = 6.0 * f64::from(zone) - 183.0;
        k0 = 0.9996;
        x0 = 500_000.0;
        y0 = if parameters.contains_key("south") {
            10_000_000.0
        } else {
            0.0
        };
    }
    if let Some(s) = parameters.get("x_0").and_then(|v| v.clone()) {
        x0 = parse_double_units(&s, "x_0")?;
    }
    if let Some(s) = parameters.get("y_0").and_then(|v| v.clone()) {
        y0 = parse_double_units(&s, "y_0")?;
    }
    if let Some(s) = parameters.get("lon_0").and_then(|v| v.clone()) {
        lon0 = parse_angle(&s, "lon_0")?;
    }
    // ICentralMeridianProvider: the oblique mercator's computed meridian wins over +lon_0.
    if let Proj::ObliqueMercator {
        central_meridian, ..
    } = &proj
    {
        lon0 = to_degrees(*central_meridian);
    }
    let pm = match parameters.get("pm").and_then(|v| v.clone()) {
        Some(s) => match prime_meridian(&s) {
            Some(v) => v,
            None => parse_angle(&s, "pm")?,
        },
        None => 0.0,
    };
    if let Some(s) = parameters.get("k_0").and_then(|v| v.clone()) {
        k0 = parse_double_units(&s, "k_0")?;
    }
    if let Proj::Mercator { scale_factor, .. } = &proj {
        k0 *= scale_factor;
    }
    let to_meter = match parameters.get("to_meter").and_then(|v| v.clone()) {
        Some(s) => parse_double_units(&s, "to_meter")?,
        None => match parameters.get("units").and_then(|v| v.clone()) {
            Some(u) => {
                let u = u.trim_matches('"');
                units_to_meters(u).ok_or_else(|| format!("No unit found for: {u}"))?
            }
            None => 1.0,
        },
    };

    Ok(Projection {
        ellps_a: ellps.a,
        proj,
        datum,
        x0,
        y0,
        lon0,
        pm,
        k0,
        to_meter,
    })
}

fn ellipsoid_by_id(id: &str) -> Option<Ellipsoid> {
    Some(match id {
        "airy" => Ellipsoid::create_ab(6_377_563.396, 6_356_256.910),
        "mod_airy" => Ellipsoid::create_ab(6_377_340.189, 6_356_034.446),
        "aust_SA" => Ellipsoid::create_arf(6_378_160.0, 298.25),
        "bessel" => Ellipsoid::create_arf(6_377_397.155, 299.152_812_8),
        "bess_nam" => Ellipsoid::create_arf(6_377_483.865, 299.152_812_8),
        "clrk66" => Ellipsoid::create_ab(6_378_206.4, 6_356_583.8),
        "clrk80" => Ellipsoid::create_arf(6_378_249.145, 293.466_3),
        "clrk80ign" => Ellipsoid::create_ab(6_378_249.2, 6_356_515.0),
        "evrst30" => Ellipsoid::create_arf(6_377_276.345, 300.801_7),
        "evrst48" => Ellipsoid::create_arf(6_377_304.063, 300.801_7),
        "evrst56" => Ellipsoid::create_arf(6_377_301.243, 300.801_7),
        "evrst69" => Ellipsoid::create_arf(6_377_295.664, 300.801_7),
        "evrstSS" => Ellipsoid::create_arf(6_377_298.556, 300.801_7),
        "fschr60" => Ellipsoid::create_arf(6_378_166.0, 298.3),
        "fschr60m" => Ellipsoid::create_arf(6_378_155.0, 298.3),
        "fschr68" => Ellipsoid::create_arf(6_378_150.0, 298.3),
        "GRS67" => Ellipsoid::create_arf(6_378_160.0, 298.247_167_427),
        "GRS80" => Ellipsoid::create_arf(6_378_137.0, 298.257_222_101),
        "intl" => Ellipsoid::create_arf(6_378_388.0, 297.0),
        "helmert" => Ellipsoid::create_arf(6_378_200.0, 298.3),
        "hough" => Ellipsoid::create_arf(6_378_270.0, 297.0),
        "krass" => Ellipsoid::create_arf(6_378_245.0, 298.3),
        "sphere" => Ellipsoid::create_ab(6_370_997.0, 6_370_997.0),
        "walbeck" => Ellipsoid::create_ab(6_376_896.0, 6_355_834.846_7),
        "WGS66" => Ellipsoid::create_arf(6_378_145.0, 298.25),
        "WGS72" => Ellipsoid::create_arf(6_378_135.0, 298.26),
        "WGS84" => Ellipsoid::wgs84(),
        _ => return None,
    })
}

fn units_to_meters(u: &str) -> Option<f64> {
    Some(match u {
        "km" => 1000.0,
        "m" => 1.0,
        "dm" => 1.0 / 10.0,
        "cm" => 1.0 / 100.0,
        "mm" => 1.0 / 1000.0,
        "kmi" => 1852.0,
        "in" => 0.0254,
        "ft" => 0.3048,
        "yd" => 0.9144,
        "mi" => 1609.344,
        "fathom" => 1.8288,
        "chain" => 20.1168,
        "link" => 0.201168,
        "us-in" => 1.0 / 39.37,
        "us-ft" => 0.304_800_609_601_219,
        "us-yd" => 0.914_401_828_803_658,
        "us-ch" => 20.116_840_233_680_47,
        "us-mi" => 1_609.347_218_694_437,
        "ind-yd" => 0.914_395_23,
        "ind-ft" => 0.304_798_41,
        "ind-ch" => 20.116_695_06,
        "degree" => 2.0 * PI * 6_378_137.0 / 360.0,
        _ => return None,
    })
}

fn prime_meridian(name: &str) -> Option<f64> {
    // CustomProjection.PRIME_MERIDANS, keyed by name.
    Some(match name {
        "greenwich" => 0.0,
        "lisbon" => parse_angle("9d07'54.862\"W", "pm").ok()?,
        "paris" => parse_angle("2d20'14.025\"E", "pm").ok()?,
        "bogota" => parse_angle("74d04'51.3\"W", "pm").ok()?,
        "madrid" => parse_angle("3d41'16.58\"W", "pm").ok()?,
        "rome" => parse_angle("12d27'8.4\"E", "pm").ok()?,
        "bern" => parse_angle("7d26'22.5\"E", "pm").ok()?,
        "jakarta" => parse_angle("106d48'27.79\"E", "pm").ok()?,
        "ferro" => parse_angle("17d40'W", "pm").ok()?,
        "brussels" => parse_angle("4d22'4.71\"E", "pm").ok()?,
        "stockholm" => parse_angle("18d3'29.8\"E", "pm").ok()?,
        "athens" => parse_angle("23d42'58.815\"E", "pm").ok()?,
        "oslo" => parse_angle("10d43'22.5\"E", "pm").ok()?,
        _ => return None,
    })
}

/// The hemisphere of a UTM zone (`TransverseMercator.Hemisphere`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hemisphere {
    North,
    South,
}

/// `TransverseMercator.locateUtmZone`: the UTM zone of a coordinate.
pub fn locate_utm_zone(lat: f64, lon: f64) -> (i32, Hemisphere) {
    (
        ((lon + 180.0) / 6.0).floor() as i32 + 1,
        if lat > 0.0 {
            Hemisphere::North
        } else {
            Hemisphere::South
        },
    )
}

// ---------------------------------------------------------------------------
// The `project` command: argument parsing and the conversion loop.
// ---------------------------------------------------------------------------

pub struct CliArgs {
    pub from: String,
    pub to: String,
    pub files: Vec<String>,
}

/// Splits the positional arguments into from/to CRS strings and file names, as ProjectionCLI does.
pub fn parse_cli_args(positionals: &[String]) -> Result<CliArgs, String> {
    let mut from = Vec::new();
    let mut to = Vec::new();
    let mut files = Vec::new();
    let mut to_seen = false;
    for arg in positionals {
        if arg.is_empty() {
            return Err("non-empty argument expected".to_string());
        }
        if let Some(rest) = arg.strip_prefix('+') {
            if rest == "to" {
                to_seen = true;
            } else if to_seen {
                to.push(arg.clone());
            } else {
                from.push(arg.clone());
            }
        } else {
            files.push(arg.clone());
        }
    }
    Ok(CliArgs {
        from: from.join(" "),
        to: to.join(" "),
        files,
    })
}

/// Splits a coordinate line into two numbers; `parser` is applied to each.
pub fn split_two(s: &str) -> Vec<&str> {
    s.split([';', ',', ' ']).filter(|p| !p.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: (f64, f64), expected: (f64, f64), tolerance: f64) {
        assert!(
            (actual.0 - expected.0).abs() <= tolerance
                && (actual.1 - expected.1).abs() <= tolerance,
            "{actual:?} != {expected:?}"
        );
    }

    /// Values recorded from JOSM's own `TransverseMercator` (and cross-checked with PROJ's
    /// `cs2cs`): `+proj=tmerc +lat_0=0 +lon_0=9 +k_0=0.9996 +x_0=500000` (UTM 32N).
    #[test]
    fn transverse_mercator_matches_the_recorded_utm_cases() {
        let projection = build_projection(
            "+proj=tmerc +ellps=WGS84 +lat_0=0 +lon_0=9 +k_0=0.9996 +x_0=500000 +y_0=0",
        )
        .unwrap();
        for ((lat, lon), expected) in [
            ((48.5, 9.2), (514774.3664332612, 5371894.889519597)),
            ((0.0, 9.0), (500000.0, 0.0)),
            ((60.0, 9.0), (500000.0, 6651411.190366014)),
            ((-33.5, 9.0), (500000.0, -3706719.2205044343)),
        ] {
            assert_close(projection.latlon2east_north(lat, lon), expected, 1e-6);
        }
    }

    /// `+proj=tmerc +lat_0=49 +lon_0=2.35`, recorded from JOSM's `TransverseMercator`.
    #[test]
    fn transverse_mercator_matches_the_recorded_paris_meridian_cases() {
        let projection =
            build_projection("+proj=tmerc +ellps=WGS84 +lat_0=49 +lon_0=2.35").unwrap();
        for ((lat, lon), expected) in [
            ((48.85, 2.35), (0.0, -16681.24268551635)),
            ((45.0, 1.0), (-106443.24314066881, -443796.4563577862)),
            ((51.0, 4.0), (115822.85439794113, 223754.32064731207)),
        ] {
            assert_close(projection.latlon2east_north(lat, lon), expected, 1e-6);
        }
    }

    /// `CustomProjectionTest.testParseAngle`, against the same table.
    #[test]
    fn parses_angles_like_custom_projection() {
        let close = |actual: f64, expected: f64| {
            assert!((actual - expected).abs() < 1e-10, "{actual} != {expected}")
        };
        close(parse_angle("0", "xxx").unwrap(), 0.0);
        close(parse_angle("1", "xxx").unwrap(), 1.0);
        close(parse_angle("1.1", "xxx").unwrap(), 1.1);
        close(parse_angle("1d", "xxx").unwrap(), 1.0);
        close(parse_angle("1.1d", "xxx").unwrap(), 1.1);
        close(parse_angle("1'", "xxx").unwrap(), 1.0 / 60.0);
        close(parse_angle("1.1'", "xxx").unwrap(), 1.1 / 60.0);
        close(parse_angle("1\"", "xxx").unwrap(), 1.0 / 3600.0);
        close(parse_angle("1.1\"", "xxx").unwrap(), 1.1 / 3600.0);
        close(parse_angle("-1.1", "xxx").unwrap(), -1.1);
        close(parse_angle("1.1N", "xxx").unwrap(), 1.1);
        close(parse_angle("1.1E", "xxx").unwrap(), 1.1);
        close(parse_angle("1.1S", "xxx").unwrap(), -1.1);
        close(parse_angle("1.1W", "xxx").unwrap(), -1.1);
        close(parse_angle("-1.1N", "xxx").unwrap(), -1.1);
        close(parse_angle("-1.1E", "xxx").unwrap(), -1.1);
        close(parse_angle("-1.1S", "xxx").unwrap(), 1.1);
        close(parse_angle("-1.1W", "xxx").unwrap(), 1.1);
        close(
            parse_angle("1.1d3'5.2\"", "xxx").unwrap(),
            1.1 + 3.0 / 60.0 + 5.2 / 3600.0,
        );
        close(parse_angle("1.1dN", "xxx").unwrap(), 1.1);
        close(parse_angle("49d30'N", "xxx").unwrap(), 49.5);
        close(parse_angle("120.0d50'W", "xxx").unwrap(), -120.8333333333);
        for s in [
            "",
            "-",
            "-N",
            "N",
            "1.1 ",
            "x",
            "1.1d1.1d",
            "1.1e",
            "1.1.1",
            ".1",
            "1.1d3\"5.2'",
        ] {
            let error = parse_angle(s, "xxxx").unwrap_err();
            assert!(error.contains("xxxx"), "{s}: {error}");
        }
    }

    /// Values recorded from JOSM's `LambertConformalConic`, 1SP and 2SP.
    #[test]
    fn lambert_conformal_conic_matches_the_recorded_cases() {
        let one_sp = build_projection("+proj=lcc +ellps=WGS84 +lat_0=34").unwrap();
        for ((lat, lon), expected) in [
            ((30.0, 10.0), (965637.0035598605, -396743.51391043304)),
            ((40.0, -5.0), (-429199.59773892583, 677579.8459862391)),
            ((34.0, 0.0), (0.0, 0.0)),
        ] {
            assert_close(one_sp.latlon2east_north(lat, lon), expected, 1e-6);
        }
        let two_sp =
            build_projection("+proj=lcc +ellps=WGS84 +lat_0=85.43 +lat_1=87 +lat_2=83.6").unwrap();
        for ((lat, lon), expected) in [
            ((80.0, 0.0), (0.0, -606863.7892356791)),
            ((85.0, 20.0), (190705.1852433274, -14487.653974138037)),
            ((86.0, -30.0), (-223182.21900665818, 123235.20186456983)),
        ] {
            assert_close(two_sp.latlon2east_north(lat, lon), expected, 1e-6);
        }
    }

    /// Values recorded from JOSM's `EquidistantCylindrical`.
    #[test]
    fn equidistant_cylindrical_matches_the_recorded_cases() {
        let plain = build_projection("+proj=eqc +ellps=WGS84").unwrap();
        for ((lat, lon), expected) in [
            ((30.0, 10.0), (1113194.9079327357, 3339584.723798207)),
            ((-20.0, -170.0), (-18924313.434856508, -2226389.8158654715)),
            ((0.0, 0.0), (0.0, 0.0)),
        ] {
            assert_close(plain.latlon2east_north(lat, lon), expected, 1e-6);
        }
        let plate = build_projection("+proj=eqc +ellps=WGS84 +lat_ts=30").unwrap();
        for ((lat, lon), expected) in [
            ((30.0, 10.0), (964055.0696332284, 3339584.723798207)),
            ((-20.0, -170.0), (-16388936.183764886, -2226389.8158654715)),
            ((60.0, 100.0), (9640550.696332285, 6679169.447596414)),
        ] {
            assert_close(plate.latlon2east_north(lat, lon), expected, 1e-6);
        }
        for (lat, lon) in [(30.0, 10.0), (-20.0, -170.0), (60.0, 100.0)] {
            let (east, north) = plate.latlon2east_north(lat, lon);
            let (back_lat, back_lon) = plate.east_north2latlon(east, north);
            assert!((back_lat - lat).abs() < 1e-9 && (back_lon - lon).abs() < 1e-9);
        }
    }

    /// Values recorded from JOSM's `Sinusoidal`, ellipsoidal and spherical.
    #[test]
    fn sinusoidal_matches_the_recorded_cases() {
        let ellipsoidal = build_projection("+proj=sinu +ellps=WGS84").unwrap();
        for ((lat, lon), expected) in [
            ((30.0, 10.0), (964862.802508965, 3320113.397940422)),
            ((-20.0, -170.0), (-17790004.672676533, -2212366.2541716346)),
            ((60.0, 100.0), (5580000.157243614, 6654072.819493812)),
        ] {
            assert_close(ellipsoidal.latlon2east_north(lat, lon), expected, 1e-6);
        }
        let spherical = build_projection("+proj=sinu +ellps=sphere").unwrap();
        for ((lat, lon), expected) in [
            ((30.0, 10.0), (962975.859011509, 3335846.228540435)),
            ((-20.0, -170.0), (-17763130.481870383, -2223897.4856936233)),
            ((60.0, 100.0), (5559743.714234061, 6671692.45708087)),
        ] {
            assert_close(spherical.latlon2east_north(lat, lon), expected, 1e-6);
        }
        for (lat, lon) in [(30.0, 10.0), (-20.0, -170.0), (60.0, 100.0)] {
            let (east, north) = ellipsoidal.latlon2east_north(lat, lon);
            let (back_lat, back_lon) = ellipsoidal.east_north2latlon(east, north);
            assert!((back_lat - lat).abs() < 1e-9 && (back_lon - lon).abs() < 1e-9);
        }
    }

    /// Values recorded from JOSM's `CassiniSoldner`.
    #[test]
    fn cassini_soldner_matches_the_recorded_cases() {
        let projection = build_projection("+proj=cass +ellps=WGS84 +lat_0=40").unwrap();
        for ((lat, lon), expected) in [
            ((41.0, 2.0), (168255.6658281747, 112971.49780212894)),
            ((35.0, -3.0), (-273823.36907816865, -550820.8653277672)),
            ((40.0, 0.0), (0.0, 0.0)),
        ] {
            assert_close(projection.latlon2east_north(lat, lon), expected, 1e-6);
        }
        // The inverse series is truncated in the original too: round trips to ~1e-7 deg.
        for (lat, lon) in [(41.0, 2.0), (35.0, -3.0), (40.0, 0.0)] {
            let (east, north) = projection.latlon2east_north(lat, lon);
            let (back_lat, back_lon) = projection.east_north2latlon(east, north);
            assert!((back_lat - lat).abs() < 1e-6 && (back_lon - lon).abs() < 1e-6);
        }
        // Spherical branch, recorded from JOSM's project CLI.
        let sphere = build_projection("+proj=cass +lat_0=10 +ellps=sphere").unwrap();
        assert_close(
            sphere.latlon2east_north(30.0, 10.0),
            (961742.8265499035, 3378239.846177829),
            1e-6,
        );
        assert_close(
            sphere.east_north2latlon(3280104.708538563, 1279674.3535312717),
            (18.720192197148677, 31.303274307670915),
            1e-9,
        );
    }

    /// Values recorded from JOSM's `PolarStereographic`, north and south.
    #[test]
    fn polar_stereographic_matches_the_recorded_cases() {
        let north = build_projection("+proj=stere +ellps=WGS84 +lat_0=90").unwrap();
        for ((lat, lon), expected) in [
            ((80.0, 10.0), (194428.50781142604, -1102658.8615663406)),
            ((60.0, -40.0), (-2202472.761767183, -2624804.8264269317)),
            ((89.0, 100.0), (109999.7764622401, 19395.928462192864)),
        ] {
            assert_close(north.latlon2east_north(lat, lon), expected, 1e-6);
        }
        let north_ts = build_projection("+proj=stere +ellps=WGS84 +lat_0=90 +lat_ts=70").unwrap();
        for ((lat, lon), expected) in [
            ((80.0, 10.0), (188568.08073384262, -1069422.7280260462)),
            ((60.0, -40.0), (-2136086.2469706023, -2545688.458918298)),
            ((89.0, 100.0), (106684.18413597142, 18811.300078041753)),
        ] {
            assert_close(north_ts.latlon2east_north(lat, lon), expected, 1e-6);
        }
        let south = build_projection("+proj=stere +ellps=WGS84 +lat_0=-90 +lat_ts=-70").unwrap();
        for ((lat, lon), expected) in [
            ((-80.0, 10.0), (188568.08073384262, 1069422.7280260462)),
            ((-60.0, -40.0), (-2136086.2469706023, 2545688.458918298)),
            ((-89.0, 100.0), (106684.18413597142, -18811.300078041753)),
        ] {
            assert_close(south.latlon2east_north(lat, lon), expected, 1e-6);
        }
        for (lat, lon) in [(80.0, 10.0), (60.0, -40.0), (89.0, 100.0)] {
            let (east, north) = north_ts.latlon2east_north(lat, lon);
            let (back_lat, back_lon) = north_ts.east_north2latlon(east, north);
            assert!((back_lat - lat).abs() < 1e-9 && (back_lon - lon).abs() < 1e-9);
        }
    }

    /// Values recorded from JOSM's `DoubleStereographic`.
    #[test]
    fn double_stereographic_matches_the_recorded_cases() {
        let projection = build_projection("+proj=sterea +ellps=WGS84 +lat_0=52.156160556").unwrap();
        for ((lat, lon), expected) in [
            ((52.0, 5.0), (343201.8910409565, -5555.273279222559)),
            ((50.0, 3.0), (215123.13167107926, -235517.11626105488)),
            ((53.0, 7.0), (469464.2896150186, 116707.2527491872)),
        ] {
            assert_close(projection.latlon2east_north(lat, lon), expected, 1e-6);
        }
        for (lat, lon) in [(52.0, 5.0), (50.0, 3.0), (53.0, 7.0)] {
            let (east, north) = projection.latlon2east_north(lat, lon);
            let (back_lat, back_lon) = projection.east_north2latlon(east, north);
            assert!((back_lat - lat).abs() < 1e-9 && (back_lon - lon).abs() < 1e-9);
        }
    }

    /// Values recorded from JOSM's `SwissObliqueMercator`.
    #[test]
    fn swiss_oblique_mercator_matches_the_recorded_cases() {
        let projection = build_projection("+proj=somerc +ellps=WGS84 +lat_0=46.951082877").unwrap();
        for ((lat, lon), expected) in [
            ((47.0, 8.0), (607397.1644491871, 36429.523853106155)),
            ((46.0, 7.0), (541587.686412664, -81546.80937408326)),
            ((46.5, 8.5), (651219.9485541413, -14840.803080938314)),
        ] {
            assert_close(projection.latlon2east_north(lat, lon), expected, 1e-6);
        }
        for (lat, lon) in [(47.0, 8.0), (46.0, 7.0), (46.5, 8.5)] {
            let (east, north) = projection.latlon2east_north(lat, lon);
            let (back_lat, back_lon) = projection.east_north2latlon(east, north);
            assert!((back_lat - lat).abs() < 1e-9 && (back_lon - lon).abs() < 1e-9);
        }
    }

    /// Values recorded from JOSM's `AlbersEqualArea`, 1SP and 2SP.
    #[test]
    fn albers_equal_area_matches_the_recorded_cases() {
        let one_sp = build_projection("+proj=aea +ellps=WGS84 +lat_0=23 +lat_1=29.5").unwrap();
        for ((lat, lon), expected) in [
            ((30.0, -96.0), (-8247293.893734497, 4383492.691128085)),
            ((40.0, -100.0), (-7669221.904465516, 5391158.203849793)),
            ((23.0, 0.0), (0.0, 0.0)),
        ] {
            assert_close(one_sp.latlon2east_north(lat, lon), expected, 1e-6);
        }
        let two_sp =
            build_projection("+proj=aea +ellps=WGS84 +lat_0=37.5 +lat_1=29.5 +lat_2=45.5").unwrap();
        for ((lat, lon), expected) in [
            ((30.0, -96.0), (-7757453.081973646, 3451883.5234981417)),
            ((40.0, -100.0), (-6984823.143639549, 4336506.846410074)),
            ((37.5, 0.0), (0.0, 0.0)),
        ] {
            assert_close(two_sp.latlon2east_north(lat, lon), expected, 1e-6);
        }
        for (lat, lon) in [(30.0, -96.0), (40.0, -100.0)] {
            let (east, north) = two_sp.latlon2east_north(lat, lon);
            let (back_lat, back_lon) = two_sp.east_north2latlon(east, north);
            assert!((back_lat - lat).abs() < 1e-9 && (back_lon - lon).abs() < 1e-9);
        }
    }

    /// Values recorded from JOSM's `LambertAzimuthalEqualArea`, all four modes.
    #[test]
    fn lambert_azimuthal_equal_area_matches_the_recorded_cases() {
        let oblique = build_projection("+proj=laea +ellps=WGS84 +lat_0=52").unwrap();
        for ((lat, lon), expected) in [
            ((52.0, 5.0), (343078.8240881927, 11773.6344343929)),
            ((48.0, 2.0), (149309.44216323277, -442822.1127685789)),
            ((55.0, 8.0), (510937.2020211673, 362210.60760883155)),
        ] {
            assert_close(oblique.latlon2east_north(lat, lon), expected, 1e-6);
        }
        let equatorial = build_projection("+proj=laea +ellps=WGS84 +lat_0=0").unwrap();
        for ((lat, lon), expected) in [
            ((10.0, 5.0), (550112.3733596466, 1105495.8282506661)),
            ((-20.0, 2.0), (212511.89191604455, -2201471.092145438)),
            ((0.0, 8.0), (889832.692353868, 0.0)),
        ] {
            assert_close(equatorial.latlon2east_north(lat, lon), expected, 1e-6);
        }
        let north = build_projection("+proj=laea +ellps=WGS84 +lat_0=90").unwrap();
        for ((lat, lon), expected) in [
            ((80.0, 5.0), (97214.30430379265, -1111164.5827689073)),
            ((60.0, 2.0), (115511.0365067128, -3307803.2983783395)),
            ((89.0, 8.0), (15544.584238861142, -110605.46404024336)),
        ] {
            assert_close(north.latlon2east_north(lat, lon), expected, 1e-6);
        }
        let south = build_projection("+proj=laea +ellps=WGS84 +lat_0=-90").unwrap();
        for ((lat, lon), expected) in [
            ((-80.0, 5.0), (97214.30430379337, 1111164.5827689155)),
            ((-60.0, 2.0), (115511.03650671265, 3307803.2983783344)),
            ((-89.0, 8.0), (15544.584238872398, 110605.46404032347)),
        ] {
            assert_close(south.latlon2east_north(lat, lon), expected, 1e-6);
        }
        // The inverse uses an authalic-latitude series: round trips to ~1e-8 deg.
        for (lat, lon) in [(52.0, 5.0), (48.0, 2.0), (55.0, 8.0)] {
            let (east, north) = oblique.latlon2east_north(lat, lon);
            let (back_lat, back_lon) = oblique.east_north2latlon(east, north);
            assert!((back_lat - lat).abs() < 1e-7 && (back_lon - lon).abs() < 1e-7);
        }
    }

    /// Values recorded from JOSM's `AzimuthalEquidistant` (polar aspects only).
    #[test]
    fn azimuthal_equidistant_matches_the_recorded_cases() {
        let north = build_projection("+proj=aeqd +ellps=WGS84 +lat_0=90 +lon_0=0").unwrap();
        for ((lat, lon), expected) in [
            ((80.0, 10.0), (193934.77490407167, -1099858.7631051145)),
            ((60.0, -40.0), (-2151984.0809895955, -2564634.7597248997)),
        ] {
            assert_close(north.latlon2east_north(lat, lon), expected, 1e-6);
        }
        let south = build_projection("+proj=aeqd +ellps=WGS84 +lat_0=-90 +lon_0=0").unwrap();
        for ((lat, lon), expected) in [
            ((-80.0, 10.0), (193934.77490407167, 1099858.7631051145)),
            ((-60.0, -40.0), (-2151984.0809895955, 2564634.7597248997)),
        ] {
            assert_close(south.latlon2east_north(lat, lon), expected, 1e-6);
        }
        let north_sphere = build_projection("+proj=aeqd +ellps=sphere +lat_0=90 +lon_0=0").unwrap();
        for ((lat, lon), expected) in [
            ((80.0, 10.0), (193087.87285438302, -1095055.7429077183)),
            ((60.0, -40.0), (-2144240.623525364, -2555406.4664728013)),
        ] {
            assert_close(north_sphere.latlon2east_north(lat, lon), expected, 1e-6);
        }
        for (lat, lon) in [(80.0, 10.0), (60.0, -40.0)] {
            let (east, north_) = north.latlon2east_north(lat, lon);
            let (back_lat, back_lon) = north.east_north2latlon(east, north_);
            assert!((back_lat - lat).abs() < 1e-9 && (back_lon - lon).abs() < 1e-9);
        }
        assert!(build_projection("+proj=aeqd +ellps=WGS84 +lat_0=0 +lon_0=0").is_err());
        assert!(build_projection("+proj=aeqd +ellps=WGS84 +lat_0=45 +lon_0=0").is_err());
    }

    /// Values recorded from JOSM's `ObliqueMercator`, azimuth and two-point forms.
    #[test]
    fn oblique_mercator_matches_the_recorded_cases() {
        let azimuth =
            build_projection("+proj=omerc +ellps=WGS84 +lat_0=45 +lonc=0 +alpha=30").unwrap();
        for ((lat, lon), expected) in [
            ((45.0, 0.0), (0.0, 0.0)),
            ((47.0, 2.0), (152122.15495467003, 224205.78127142298)),
            ((43.0, -2.0), (-163091.95992865396, -220241.39312326838)),
        ] {
            assert_close(azimuth.latlon2east_north(lat, lon), expected, 1e-6);
        }
        let two_point = build_projection(
            "+proj=omerc +ellps=WGS84 +lat_0=45 +lat_1=40 +lon_1=0 +lat_2=50 +lon_2=3",
        )
        .unwrap();
        for ((lat, lon), expected) in [
            ((45.0, 0.0), (-107674.35648982004, 906.3981319881551)),
            ((47.0, 2.0), (48257.648020352455, 222493.79903390264)),
            ((43.0, -2.0), (-274417.93188023224, -216702.1981980817)),
        ] {
            assert_close(two_point.latlon2east_north(lat, lon), expected, 1e-6);
        }
        for (lat, lon) in [(45.0, 0.0), (47.0, 2.0), (43.0, -2.0)] {
            let (east, north) = azimuth.latlon2east_north(lat, lon);
            let (back_lat, back_lon) = azimuth.east_north2latlon(east, north);
            assert!((back_lat - lat).abs() < 1e-9 && (back_lon - lon).abs() < 1e-9);
        }
    }

    #[test]
    fn transverse_mercator_round_trips() {
        let projection =
            build_projection("+proj=tmerc +ellps=WGS84 +lat_0=49 +lon_0=2.35").unwrap();
        for (lat, lon) in [(48.85, 2.35), (45.0, 1.0), (51.0, 4.0), (-20.0, 2.0)] {
            let (east, north) = projection.latlon2east_north(lat, lon);
            let (back_lat, back_lon) = projection.east_north2latlon(east, north);
            assert!((back_lat - lat).abs() < 1e-9, "{back_lat} != {lat}");
            assert!((back_lon - lon).abs() < 1e-9, "{back_lon} != {lon}");
        }
    }

    #[test]
    fn locate_utm_zone_matches_josm() {
        assert_eq!(
            locate_utm_zone(50.5685716, 11.232274),
            (32, Hemisphere::North)
        );
        assert_eq!(locate_utm_zone(-33.0, 15.0), (33, Hemisphere::South));
        assert_eq!(locate_utm_zone(0.0, -180.0), (1, Hemisphere::South));
        assert_eq!(locate_utm_zone(10.0, 180.0), (61, Hemisphere::North));
        assert_eq!(locate_utm_zone(-10.0, -70.0), (19, Hemisphere::South));
    }

    /// Values recorded from JOSM's `Mercator` (`+proj=merc +datum=WGS84`).
    #[test]
    fn mercator_matches_the_recorded_cases() {
        let projection = build_projection("+proj=merc +datum=WGS84").unwrap();
        for ((lat, lon), expected) in [
            (
                (50.5685716, 11.232274),
                (1250371.0221305261, 6512307.8832437685),
            ),
            ((-33.0, -70.0), (-7792364.355529149, -3872033.732897177)),
            ((4.5, 52.0), (5788613.521250226, 498103.4433293763)),
        ] {
            assert_close(projection.latlon2east_north(lat, lon), expected, 1e-6);
        }
        for (lat, lon) in [(50.5685716, 11.232274), (-33.0, -70.0)] {
            let (east, north) = projection.latlon2east_north(lat, lon);
            let (back_lat, back_lon) = projection.east_north2latlon(east, north);
            assert!((back_lat - lat).abs() < 1e-9 && (back_lon - lon).abs() < 1e-9);
        }
    }

    /// Values recorded from JOSM's `CustomProjection` UTM shortcut (`+proj=utm +zone=`).
    #[test]
    fn utm_zone_shortcut_matches_the_recorded_cases() {
        let north = build_projection("+proj=utm +zone=32 +datum=WGS84").unwrap();
        for ((lat, lon), expected) in [
            (
                (50.5685716, 11.232274),
                (658078.2158046364, 5604229.237195034),
            ),
            ((0.0, 9.0), (500000.0, 0.0)),
            ((4.5, 52.0), (5787093.639098755, 680248.6779080002)),
        ] {
            assert_close(north.latlon2east_north(lat, lon), expected, 1e-6);
        }
        let south = build_projection("+proj=utm +zone=33 +south +datum=WGS84").unwrap();
        for ((lat, lon), expected) in [
            (
                (50.5685716, 11.232274),
                (233213.02064911427, 1.5608629886125974e7),
            ),
            ((15.0, -33.0), (-5264170.5500596855, 1.2417946679041013e7)),
        ] {
            assert_close(south.latlon2east_north(lat, lon), expected, 1e-6);
        }
        assert_eq!(
            build_projection("+proj=utm +datum=WGS84")
                .map(|_| ())
                .unwrap_err(),
            "UTM projection ('+proj=utm') requires '+zone=...' parameter."
        );
        assert_eq!(
            build_projection("+proj=utm +zone=61 +datum=WGS84")
                .map(|_| ())
                .unwrap_err(),
            "Expected integer value in range 1-60 for '+zone=...' parameter."
        );
    }

    /// Values recorded from JOSM's `CustomProjection` named prime meridians and units.
    #[test]
    fn prime_meridians_and_units_match_the_recorded_cases() {
        let paris = build_projection("+proj=merc +pm=paris +datum=WGS84").unwrap();
        assert_close(
            paris.latlon2east_north(50.5685716, 11.232274),
            (990191.8614300056, 6512307.8832437685),
            1e-6,
        );
        assert_close(
            paris.east_north2latlon(990191.8614300056, 6512307.8832437685),
            (50.5685716, 11.232274),
            1e-9,
        );
        let feet = build_projection("+proj=merc +units=ft +datum=WGS84").unwrap();
        assert_close(
            feet.latlon2east_north(50.5685716, 11.232274),
            (4102267.132974167, 2.136583951195462e7),
            1e-6,
        );
        let quoted = build_projection("+proj=merc +units=\"ft\" +datum=WGS84").unwrap();
        assert_close(
            quoted.latlon2east_north(50.5685716, 11.232274),
            (4102267.132974167, 2.136583951195462e7),
            1e-6,
        );
    }

    /// Values recorded from JOSM's `DoubleStereographic` and `SwissObliqueMercator` on the
    /// Bessel ellipsoid.
    #[test]
    fn bessel_ellipsoid_matches_the_recorded_cases() {
        let sterea = build_projection(
            "+proj=sterea +lat_0=52.15616055555555 +lon_0=5.38763888888889 +k_0=0.9999079 \
             +x_0=155000 +y_0=463000 +ellps=bessel",
        )
        .unwrap();
        assert_close(
            sterea.latlon2east_north(52.0, 4.5),
            (94052.73017987664, 446000.2043564921),
            1e-6,
        );
        assert_close(
            sterea.latlon2east_north(51.0, 5.0),
            (127791.80226979894, 334460.68468185107),
            1e-6,
        );
        let somerc = build_projection(
            "+proj=somerc +lat_0=46.95240555555556 +lon_0=7.439583333333333 +k_0=1 \
             +x_0=600000 +y_0=200000 +ellps=bessel",
        )
        .unwrap();
        assert_close(
            somerc.latlon2east_north(46.9, 7.4),
            (596984.2025216725, 194175.51828952035),
            1e-6,
        );
        assert_close(
            somerc.latlon2east_north(47.2, 8.0),
            (642458.6165234176, 227674.39980871003),
            1e-6,
        );
    }

    /// Values recorded from JOSM's datum classes (`ThreeParameterDatum`,
    /// `SevenParameterDatum`, `CentricDatum`) through the project CLI.
    #[test]
    fn datums_match_the_recorded_cases() {
        for (crs, expected) in [
            (
                "+proj=tmerc +lat_0=0 +lon_0=9 +datum=potsdam",
                (158215.58305827616, 5606033.347291455),
            ),
            (
                "+proj=tmerc +lat_0=0 +lon_0=9 +datum=OSGB36",
                (158326.7695548883, 5605967.847425735),
            ),
            (
                "+proj=tmerc +lat_0=0 +lon_0=9 +datum=carthage",
                (158096.19804964843, 5606028.813836653),
            ),
            (
                "+proj=tmerc +lat_0=0 +lon_0=9 +ellps=WGS84 +towgs84=1,2,3",
                (158139.73124326247, 5606470.925887706),
            ),
            (
                "+proj=tmerc +lat_0=0 +lon_0=9 +ellps=WGS84 +towgs84=1,2,3,0.1,0.2,0.3,4",
                (158136.91874420285, 5606476.382091509),
            ),
            (
                "+proj=tmerc +lat_0=0 +lon_0=9 +ellps=bessel +towgs84=0,0,0",
                (158124.14585486727, 5605831.580067759),
            ),
            (
                // +datum wins over +towgs84=0,0,0.
                "+proj=tmerc +lat_0=0 +lon_0=9 +datum=potsdam +towgs84=0,0,0",
                (158215.58305827616, 5606033.347291455),
            ),
        ] {
            let projection = build_projection(crs).unwrap();
            assert_close(
                projection.latlon2east_north(50.5685716, 11.232274),
                expected,
                1e-6,
            );
        }
        let potsdam = build_projection("+proj=tmerc +lat_0=0 +lon_0=9 +datum=potsdam").unwrap();
        assert_close(
            potsdam.east_north2latlon(158215.58305827616, 5606033.347291455),
            (50.568571604787174, 11.232274009656688),
            1e-9,
        );
        assert_eq!(
            build_projection("+proj=merc +datum=nope")
                .map(|_| ())
                .unwrap_err(),
            "Unknown datum identifier: 'nope'"
        );
        assert_eq!(
            build_projection("+proj=merc +ellps=WGS84 +towgs84=1,2")
                .map(|_| ())
                .unwrap_err(),
            "Unexpected number of arguments for parameter 'towgs84' (must be 3 or 7)"
        );
        assert_eq!(
            build_projection("+proj=merc +ellps=WGS84 +towgs84=1,2,x")
                .map(|_| ())
                .unwrap_err(),
            "Unable to parse value of parameter 'towgs84' ('x')"
        );
    }

    #[test]
    fn java_double_to_string_handles_small_values_without_hanging() {
        // The value below 1 used to be formatted with a wrapped position and
        // looped until the process ran out of memory; 0.5 was already wrong.
        assert_eq!(java_double_to_string(0.5), "0.5");
        assert_eq!(java_double_to_string(0.05), "0.05");
        assert_eq!(java_double_to_string(0.005), "0.005");
        assert_eq!(java_double_to_string(-0.005), "-0.005");
        assert_eq!(java_double_to_string(0.001), "0.001");
        assert_eq!(java_double_to_string(0.0005), "5.0E-4");
        // Larger values keep their notation.
        assert_eq!(java_double_to_string(12.5), "12.5");
        assert_eq!(java_double_to_string(1.0), "1.0");
        assert_eq!(java_double_to_string(-0.0), "-0.0");
        assert_eq!(java_double_to_string(f64::NAN), "NaN");
    }
}
