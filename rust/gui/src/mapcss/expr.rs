//! MapCSS expressions: the parser and evaluator for the subset of JOSM's
//! `ExpressionFactory`/`Functions` that the validator stylesheets use.
//!
//! Values follow the Java engine: numbers are floats/doubles, bare identifiers are
//! `Keyword` strings, and conversions mirror `Cascade.convertTo` (string, float, boolean).
//! Function arguments are converted like the Java function factories do, so a missing tag
//! makes e.g. `equal(...)` return null (the condition then does not match).

use crate::mapcss::data::{DataSet, Tags};
use crate::mapcss::data::Prim;

/// A MapCSS value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    List(Vec<Value>),
    /// An OSM primitive, as returned by `parent_osm_primitives(...)`.
    Prim(Prim),
}

impl Value {
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// `Cascade.convertTo(o, String.class)`: null stays null.
    pub fn as_string(&self) -> Option<String> {
        match self {
            Value::Null => None,
            Value::Str(s) => Some(s.clone()),
            Value::Bool(b) => Some(b.to_string()),
            Value::Num(n) => Some(crate::mapcss::data::java_double_to_string(*n)),
            Value::List(items) => Some(format!(
                "[{}]",
                items
                    .iter()
                    .map(|item| item.as_string().unwrap_or_else(|| "null".to_string()))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
            Value::Prim(prim) => Some(prim_to_string(*prim)),
        }
    }

    /// `Cascade.convertTo(o, float.class)`.
    pub fn as_number(&self) -> Option<f64> {
        match self {
            Value::Num(n) => Some(*n),
            Value::Str(s) if !s.is_empty() => s.parse::<f64>().ok(),
            _ => None,
        }
    }

    /// `Cascade.convertTo(o, boolean.class)`.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Null => None,
            Value::Bool(b) => Some(*b),
            Value::Str(s) => Some(!(s.is_empty()
                || s == "false"
                || s == "no"
                || s == "0"
                || s == "0.0")),
            Value::Num(n) => Some(*n != 0.0),
            Value::List(items) => Some(!items.is_empty()),
            Value::Prim(_) => None,
        }
    }

    /// The Java `ExpressionCondition` test: the value converted to boolean is true.
    pub fn truthy(&self) -> bool {
        self.as_bool() == Some(true)
    }
}

pub fn prim_to_string(prim: Prim) -> String {
    match prim {
        Prim::Node(id) => format!("node/{id}"),
        Prim::Way(id) => format!("way/{id}"),
        Prim::Relation(id) => format!("relation/{id}"),
    }
}

/// The environment an expression is evaluated in: the current primitive plus the
/// parent/child/index link information a selector matched.
#[derive(Clone, Copy)]
pub struct EvalEnv<'a> {
    pub ds: &'a DataSet,
    pub prim: Prim,
    pub parent: Option<Prim>,
    pub child: Option<Prim>,
    pub index: Option<usize>,
    pub count: Option<usize>,
}

impl<'a> EvalEnv<'a> {
    pub fn new(ds: &'a DataSet, prim: Prim) -> Self {
        EvalEnv {
            ds,
            prim,
            parent: None,
            child: None,
            index: None,
            count: None,
        }
    }

    pub fn tags(&self) -> Option<&'a Tags> {
        tags_of(self.ds, self.prim)
    }

    fn parent_tags(&self) -> Option<&'a Tags> {
        self.parent.and_then(|parent| tags_of(self.ds, parent))
    }

    fn child_tags(&self) -> Option<&'a Tags> {
        self.child.and_then(|child| tags_of(self.ds, child))
    }

    /// All primitives that refer to `prim` (ways containing a node, relations
    /// containing the member), in dataset order.
    fn referrers(&self) -> Vec<Prim> {
        referrers(self.ds, self.prim)
    }
}

pub fn tags_of(ds: &DataSet, prim: Prim) -> Option<&Tags> {
    match prim {
        Prim::Node(id) => ds.node(id).map(|node| &node.tags),
        Prim::Way(id) => ds.way(id).map(|way| &way.tags),
        Prim::Relation(id) => ds.relation(id).map(|relation| &relation.tags),
    }
}

// ---------------------------------------------------------------------------------------
// Territories
// ---------------------------------------------------------------------------------------

/// Rings (lon, lat pairs) of every ISO3166-1/ISO3166-2 territory, built from the embedded
/// `boundaries.osm`, plus the left-hand-traffic boundary under [`LEFT_DRIVING`].
type TerritoryRings = std::collections::HashMap<String, Vec<Vec<(f64, f64)>>>;

const LEFT_DRIVING: &str = "\u{0}left-driving";

fn territories() -> &'static TerritoryRings {
    static DATA: std::sync::OnceLock<TerritoryRings> = std::sync::OnceLock::new();
    DATA.get_or_init(|| {
        let (data, order) = rosm_core::xml::parse_str_ordered(include_str!(
            "../../../../resources/data/boundaries.osm"
        ));
        let mut rings: TerritoryRings = std::collections::HashMap::new();
        let mut add = |code: &str, ring: Vec<(f64, f64)>| {
            if ring.len() >= 3 {
                rings.entry(code.to_string()).or_default().push(ring);
            }
        };
        let way_ring = |id: i64| -> Vec<(f64, f64)> {
            data.way(id)
                .map(|way| {
                    way.nodes
                        .iter()
                        .filter_map(|node| data.node(*node))
                        .map(|node| (node.lon, node.lat))
                        .collect()
                })
                .unwrap_or_default()
        };
        for reference in order {
            match reference {
                rosm_core::xml::PrimitiveRef::Node(_) => {}
                rosm_core::xml::PrimitiveRef::Way(id) => {
                    let Some(way) = data.way(id) else { continue };
                    let ring = way_ring(id);
                    for (key, value) in way.tags.iter() {
                        if key == "ISO3166-1:alpha2" || key == "ISO3166-2" {
                            add(value, ring.clone());
                        } else if key == "driving_side" && value == "left" {
                            add(LEFT_DRIVING, ring.clone());
                        }
                    }
                }
                rosm_core::xml::PrimitiveRef::Relation(id) => {
                    let Some(relation) = data.relation(id) else { continue };
                    let mut member_rings = Vec::new();
                    for member in &relation.members {
                        if member.kind == "way" {
                            member_rings.push(way_ring(member.id));
                        }
                    }
                    for (key, value) in relation.tags.iter() {
                        if key == "ISO3166-1:alpha2" || key == "ISO3166-2" {
                            for ring in &member_rings {
                                add(value, ring.clone());
                            }
                        } else if key == "driving_side" && value == "left" {
                            for member in &relation.members {
                                if member.kind == "way" && member.role == "outer" {
                                    add(LEFT_DRIVING, way_ring(member.id));
                                }
                            }
                        }
                    }
                }
            }
        }
        rings
    })
}

/// Even-odd point-in-polygon over a ring collection (Java `Area.contains` with the
/// winding rule `WIND_EVEN_ODD`).
fn point_in_rings(rings: &[Vec<(f64, f64)>], lon: f64, lat: f64) -> bool {
    let mut inside = false;
    for ring in rings {
        for pair in ring.windows(2) {
            let (x1, y1) = pair[0];
            let (x2, y2) = pair[1];
            if (y1 > lat) != (y2 > lat)
                && lon < (x2 - x1) * (lat - y1) / (y2 - y1) + x1
            {
                inside = !inside;
            }
        }
    }
    inside
}

/// The center of a primitive: its coordinate for a node, the bounding-box center otherwise.
fn center_of(ds: &DataSet, prim: Prim) -> Option<(f64, f64)> {
    let mut min = (f64::INFINITY, f64::INFINITY);
    let mut max = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    let mut any = false;
    let mut visit = |lon: f64, lat: f64| {
        any = true;
        min.0 = min.0.min(lon);
        min.1 = min.1.min(lat);
        max.0 = max.0.max(lon);
        max.1 = max.1.max(lat);
    };
    match prim {
        Prim::Node(id) => {
            let node = ds.node(id)?;
            return Some((node.lon, node.lat));
        }
        Prim::Way(id) => {
            let way = ds.way(id)?;
            for node in &way.nodes {
                if let Some(node) = ds.node(*node) {
                    visit(node.lon, node.lat);
                }
            }
        }
        Prim::Relation(id) => {
            let relation = ds.relation(id)?;
            for (kind, member, _) in &relation.members {
                match kind.as_str() {
                    "node" => {
                        if let Some(node) = ds.node(*member) {
                            visit(node.lon, node.lat);
                        }
                    }
                    "way" => {
                        if let Some(way) = ds.way(*member) {
                            for node in &way.nodes {
                                if let Some(node) = ds.node(*node) {
                                    visit(node.lon, node.lat);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if any {
        Some(((min.0 + max.0) / 2.0, (min.1 + max.1) / 2.0))
    } else {
        None
    }
}

/// `Functions.inside` / `Functions.outside`: is the primitive's center inside a territory
/// matching one of the comma-separated ISO3166 codes?
pub fn inside_territory(ds: &DataSet, prim: Prim, codes: &str) -> bool {
    let Some((lon, lat)) = center_of(ds, prim) else {
        return false;
    };
    let territories = territories();
    codes.to_uppercase().split(',').any(|code| {
        let code = code.trim();
        territories
            .get(code)
            .is_some_and(|rings| point_in_rings(rings, lon, lat))
    })
}

/// `RightAndLefthandTraffic.isRightHandTraffic`: not inside a left-driving boundary.
pub fn is_right_hand_traffic(ds: &DataSet, prim: Prim) -> bool {
    let Some((lon, lat)) = center_of(ds, prim) else {
        return false;
    };
    territories()
        .get(LEFT_DRIVING)
        .is_none_or(|rings| !point_in_rings(rings, lon, lat))
}


/// Primitives referring to `prim`: ways that contain a node, relations that contain the
/// node/way/relation, in dataset order (ways before relations, as `getReferrers()` visits).
pub fn referrers(ds: &DataSet, prim: Prim) -> Vec<Prim> {
    let mut out = Vec::new();
    let (kind, id) = match prim {
        Prim::Node(id) => (0, id),
        Prim::Way(id) => (1, id),
        Prim::Relation(id) => (2, id),
    };
    if kind == 0
        && let Some(ways) = ds.node_ways().get(&id)
    {
        for way_id in ways {
            out.push(Prim::Way(*way_id));
        }
    }
    if let Some(relations) = ds.member_relations().get(&(kind, id)) {
        for relation_id in relations {
            out.push(Prim::Relation(*relation_id));
        }
    }
    out
}

/// A parsed expression.
#[derive(Clone, Debug)]
pub enum Expr {
    Literal(Value),
    Call(String, Vec<Expr>),
}

/// Parses an expression, or returns `None` when the text is not one.
pub fn parse(text: &str) -> Option<Expr> {
    let mut parser = Parser {
        chars: text.chars().collect(),
        pos: 0,
        depth: 0,
    };
    let expr = parser.expression()?;
    parser.skip_ws();
    if parser.pos == parser.chars.len() {
        Some(expr)
    } else {
        None
    }
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    /// Nesting depth, bounded by [`MAX_EXPR_DEPTH`] so a hostile expression
    /// cannot overflow the stack (and the parsed tree stays shallow enough
    /// for the recursive evaluator and drop).
    depth: usize,
}

/// How deeply parentheses, function calls and unary operators may nest.
const MAX_EXPR_DEPTH: usize = 64;

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn skip_ws(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.pos += 1;
        }
    }

    fn expression(&mut self) -> Option<Expr> {
        self.ternary()
    }

    fn ternary(&mut self) -> Option<Expr> {
        let condition = self.or()?;
        self.skip_ws();
        if self.eat('?') {
            let first = self.expression()?;
            self.skip_ws();
            if !self.eat(':') {
                return None;
            }
            let second = self.expression()?;
            return Some(Expr::Call(
                "cond".to_string(),
                vec![condition, first, second],
            ));
        }
        Some(condition)
    }

    fn or(&mut self) -> Option<Expr> {
        let mut left = self.and()?;
        loop {
            self.skip_ws();
            if self.peek() == Some('|') && self.chars.get(self.pos + 1) == Some(&'|') {
                self.pos += 2;
                let right = self.and()?;
                left = Expr::Call("or".to_string(), vec![left, right]);
            } else {
                return Some(left);
            }
        }
    }

    fn and(&mut self) -> Option<Expr> {
        let mut left = self.relational()?;
        loop {
            self.skip_ws();
            if self.peek() == Some('&') && self.chars.get(self.pos + 1) == Some(&'&') {
                self.pos += 2;
                let right = self.relational()?;
                left = Expr::Call("and".to_string(), vec![left, right]);
            } else {
                return Some(left);
            }
        }
    }

    fn relational(&mut self) -> Option<Expr> {
        let left = self.additive()?;
        self.skip_ws();
        let (name, len) = if self.peek() == Some('>') && self.chars.get(self.pos + 1) == Some(&'=') {
            ("greater_equal", 2)
        } else if self.peek() == Some('<') && self.chars.get(self.pos + 1) == Some(&'=') {
            ("less_equal", 2)
        } else if self.peek() == Some('!') && self.chars.get(self.pos + 1) == Some(&'=') {
            ("not_equal", 2)
        } else if self.peek() == Some('=') && self.chars.get(self.pos + 1) == Some(&'=') {
            ("equal", 2)
        } else if self.peek() == Some('=') {
            ("equal", 1)
        } else if self.peek() == Some('>') {
            ("greater", 1)
        } else if self.peek() == Some('<') {
            ("less", 1)
        } else {
            return Some(left);
        };
        self.pos += len;
        let right = self.additive()?;
        Some(Expr::Call(name.to_string(), vec![left, right]))
    }

    fn additive(&mut self) -> Option<Expr> {
        let mut left = self.multiplicative()?;
        loop {
            self.skip_ws();
            let name = match self.peek() {
                Some('+') => "plus",
                Some('-') => "minus",
                _ => return Some(left),
            };
            self.pos += 1;
            let right = self.multiplicative()?;
            left = Expr::Call(name.to_string(), vec![left, right]);
        }
    }

    fn multiplicative(&mut self) -> Option<Expr> {
        let mut left = self.unary()?;
        loop {
            self.skip_ws();
            let name = match self.peek() {
                Some('*') => "times",
                Some('/') => "divided_by",
                _ => return Some(left),
            };
            self.pos += 1;
            let right = self.unary()?;
            left = Expr::Call(name.to_string(), vec![left, right]);
        }
    }

    fn unary(&mut self) -> Option<Expr> {
        if self.depth >= MAX_EXPR_DEPTH {
            return None;
        }
        self.depth += 1;
        let result = self.unary_inner();
        self.depth -= 1;
        result
    }

    fn unary_inner(&mut self) -> Option<Expr> {
        self.skip_ws();
        match self.peek() {
            Some('!') => {
                self.pos += 1;
                let inner = self.unary()?;
                Some(Expr::Call("not".to_string(), vec![inner]))
            }
            Some('-') => {
                self.pos += 1;
                let inner = self.unary()?;
                Some(Expr::Call(
                    "minus".to_string(),
                    vec![Expr::Literal(Value::Num(0.0)), inner],
                ))
            }
            _ => self.primary(),
        }
    }

    fn primary(&mut self) -> Option<Expr> {
        self.skip_ws();
        match self.peek()? {
            '(' => {
                self.pos += 1;
                let inner = self.expression()?;
                self.skip_ws();
                if !self.eat(')') {
                    return None;
                }
                Some(inner)
            }
            '"' | '\'' => {
                let quote = self.peek()?;
                self.pos += 1;
                let mut value = String::new();
                loop {
                    let c = self.peek()?;
                    self.pos += 1;
                    if c == quote {
                        break;
                    }
                    if c == '\\' {
                        let escaped = self.peek()?;
                        self.pos += 1;
                        value.push(match escaped {
                            'n' => '\n',
                            't' => '\t',
                            'r' => '\r',
                            other => other,
                        });
                    } else {
                        value.push(c);
                    }
                }
                Some(Expr::Literal(Value::Str(value)))
            }
            c if c.is_ascii_digit() || c == '.' => {
                let start = self.pos;
                while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '.') {
                    self.pos += 1;
                }
                let text: String = self.chars[start..self.pos].iter().collect();
                text.parse::<f64>().ok().map(|n| Expr::Literal(Value::Num(n)))
            }
            c if c.is_alphabetic() || c == '_' => {
                let start = self.pos;
                while self
                    .peek()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '-')
                {
                    self.pos += 1;
                }
                let name: String = self.chars[start..self.pos].iter().collect();
                self.skip_ws();
                if self.peek() == Some('(') {
                    self.pos += 1;
                    let mut args = Vec::new();
                    self.skip_ws();
                    if !self.eat(')') {
                        loop {
                            args.push(self.expression()?);
                            self.skip_ws();
                            if self.eat(',') {
                                continue;
                            }
                            if self.eat(')') {
                                break;
                            }
                            return None;
                        }
                    }
                    Some(Expr::Call(name, args))
                } else {
                    Some(Expr::Literal(Value::Str(name)))
                }
            }
            _ => None,
        }
    }
}

/// Evaluates an expression in an environment.
pub fn eval(expr: &Expr, env: &EvalEnv) -> Value {
    match expr {
        Expr::Literal(value) => value.clone(),
        Expr::Call(name, args) => call(name, args, env),
    }
}

fn eval_arg(args: &[Expr], index: usize, env: &EvalEnv) -> Value {
    args.get(index).map(|arg| eval(arg, env)).unwrap_or(Value::Null)
}

fn string_arg(args: &[Expr], index: usize, env: &EvalEnv) -> Option<String> {
    eval_arg(args, index, env).as_string()
}

fn number_arg(args: &[Expr], index: usize, env: &EvalEnv) -> Option<f64> {
    eval_arg(args, index, env).as_number()
}

fn call(name: &str, args: &[Expr], env: &EvalEnv) -> Value {
    match name {
        // Lazily evaluated operators.
        "and" => Value::Bool(
            args.iter()
                .all(|arg| eval(arg, env).as_bool() == Some(true)),
        ),
        "or" => Value::Bool(
            args.iter()
                .any(|arg| eval(arg, env).as_bool() == Some(true)),
        ),
        "cond" => {
            if eval_arg(args, 0, env).as_bool() == Some(true) {
                eval_arg(args, 1, env)
            } else {
                eval_arg(args, 2, env)
            }
        }
        // Tag access.
        "tag" => {
            let Some(key) = string_arg(args, 0, env) else {
                return Value::Null;
            };
            match env.tags().and_then(|tags| tags.get(&key)) {
                Some(value) => Value::Str(value.to_string()),
                None => Value::Null,
            }
        }
        "child_tag" => {
            let Some(key) = string_arg(args, 0, env) else {
                return Value::Null;
            };
            match env.child_tags().and_then(|tags| tags.get(&key)) {
                Some(value) => Value::Str(value.to_string()),
                None => Value::Null,
            }
        }
        "parent_tag" => {
            let Some(key) = string_arg(args, 0, env) else {
                return Value::Null;
            };
            if let Some(tags) = env.parent_tags() {
                return tags
                    .get(&key)
                    .map(|value| Value::Str(value.to_string()))
                    .unwrap_or(Value::Null);
            }
            env.referrers()
                .into_iter()
                .find_map(|parent| {
                    tags_of(env.ds, parent)
                        .and_then(|tags| tags.get(&key))
                        .map(|value| Value::Str(value.to_string()))
                })
                .unwrap_or(Value::Null)
        }
        "parent_tags" => {
            let Some(key) = string_arg(args, 0, env) else {
                return Value::Null;
            };
            let mut values: Vec<String> = Vec::new();
            if let Some(tags) = env.parent_tags() {
                if let Some(value) = tags.get(&key) {
                    values.push(value.to_string());
                }
            } else {
                for parent in env.referrers() {
                    if let Some(value) = tags_of(env.ds, parent).and_then(|tags| tags.get(&key)) {
                        if !values.iter().any(|known| known == value) {
                            values.push(value.to_string());
                        }
                    }
                }
            }
            values.sort_by(|a, b| alphanum_cmp(a, b));
            Value::List(values.into_iter().map(Value::Str).collect())
        }
        "parent_osm_primitives" => {
            let key = string_arg(args, 0, env);
            let key_value = string_arg(args, 1, env);
            let filter = |prim: Prim| -> bool {
                let Some(tags) = tags_of(env.ds, prim) else {
                    return false;
                };
                match &key {
                    None => true,
                    Some(key) => match tags.get(key) {
                        None => false,
                        Some(value) => match &key_value {
                            None => true,
                            Some(pattern) => super::regex(pattern)
                                .map(|regex| regex.is_match(value).unwrap_or(false))
                                .unwrap_or(false),
                        },
                    },
                }
            };
            if let Some(parent) = env.parent {
                return if filter(parent) {
                    Value::List(vec![Value::Prim(parent)])
                } else {
                    Value::List(Vec::new())
                };
            }
            Value::List(
                env.referrers()
                    .into_iter()
                    .filter(|prim| filter(*prim))
                    .map(Value::Prim)
                    .collect(),
            )
        }
        "has_tag_key" => match string_arg(args, 0, env) {
            Some(key) => Value::Bool(
                env.tags().is_some_and(|tags| tags.contains_key(&key)),
            ),
            None => Value::Null,
        },
        "number_of_tags" => Value::Num(
            env.tags().map(|tags| tags.len()).unwrap_or(0) as f64,
        ),
        "tag_regex" => {
            let Some(pattern) = string_arg(args, 0, env) else {
                return Value::Null;
            };
            let flags = string_arg(args, 1, env).unwrap_or_default();
            let Some(tags) = env.tags() else {
                return Value::List(Vec::new());
            };
            let mut inline = String::new();
            if flags.contains('i') {
                inline.push('i');
            }
            if flags.contains('m') {
                inline.push('m');
            }
            if flags.contains('s') {
                inline.push('s');
            }
            let pattern = if inline.is_empty() {
                pattern
            } else {
                format!("(?{inline}){pattern}")
            };
            let Some(regex) = super::regex(&pattern) else {
                return Value::Null;
            };
            Value::List(
                tags.iter()
                    .filter(|(key, _)| regex.is_match(key).unwrap_or(false))
                    .map(|(_, value)| Value::Str(value.to_string()))
                    .collect(),
            )
        }
        // Collections and strings.
        "count" => match eval_arg(args, 0, env) {
            Value::List(items) => Value::Num(items.len() as f64),
            _ => Value::Null,
        },
        "length" => match eval_arg(args, 0, env) {
            Value::List(items) => Value::Num(items.len() as f64),
            Value::Str(s) => Value::Num(s.chars().count() as f64),
            other => match other.as_string() {
                Some(s) => Value::Num(s.chars().count() as f64),
                None => Value::Null,
            },
        },
        "split" => {
            let (Some(separator), Some(text)) =
                (string_arg(args, 0, env), string_arg(args, 1, env))
            else {
                return Value::Null;
            };
            Value::List(
                text.split(separator.as_str())
                    .map(|part| Value::Str(part.to_string()))
                    .collect(),
            )
        }
        "get" => {
            let list = eval_arg(args, 0, env);
            let Some(index) = number_arg(args, 1, env) else {
                return Value::Null;
            };
            match list {
                Value::List(items) => {
                    let index = index.round() as i64;
                    if index >= 0 && (index as usize) < items.len() {
                        items[index as usize].clone()
                    } else {
                        Value::Null
                    }
                }
                _ => Value::Null,
            }
        }
        "join_list" => {
            let (Some(separator), Value::List(items)) =
                (string_arg(args, 0, env), eval_arg(args, 1, env))
            else {
                return Value::Null;
            };
            Value::Str(
                items
                    .iter()
                    .map(|item| item.as_string().unwrap_or_default())
                    .collect::<Vec<_>>()
                    .join(&separator),
            )
        }
        "join" => {
            let Some(separator) = string_arg(args, 0, env) else {
                return Value::Null;
            };
            let parts: Vec<String> = args
                .iter()
                .skip(1)
                .map(|arg| eval(arg, env).as_string().unwrap_or_default())
                .collect();
            Value::Str(parts.join(&separator))
        }
        "concat" => Value::Str(
            args.iter()
                .map(|arg| eval(arg, env).as_string().unwrap_or_default())
                .collect::<Vec<_>>()
                .join(""),
        ),
        "uniq_list" => match eval_arg(args, 0, env) {
            Value::List(items) => {
                let mut unique: Vec<Value> = Vec::new();
                for item in items {
                    if !unique.contains(&item) {
                        unique.push(item);
                    }
                }
                Value::List(unique)
            }
            _ => Value::Null,
        },
        "uniq" => {
            let mut unique: Vec<Value> = Vec::new();
            for arg in args {
                let value = eval(arg, env);
                if !unique.contains(&value) {
                    unique.push(value);
                }
            }
            Value::List(unique)
        }
        "sort_list" => match eval_arg(args, 0, env) {
            Value::List(mut items) => {
                items.sort_by(|a, b| {
                    alphanum_cmp(
                        &a.as_string().unwrap_or_default(),
                        &b.as_string().unwrap_or_default(),
                    )
                });
                Value::List(items)
            }
            _ => Value::Null,
        },
        "sort" => {
            if args.len() == 1
                && let Value::List(mut items) = eval_arg(args, 0, env)
            {
                items.sort_by(|a, b| {
                    alphanum_cmp(
                        &a.as_string().unwrap_or_default(),
                        &b.as_string().unwrap_or_default(),
                    )
                });
                return Value::List(items);
            }
            let mut items: Vec<String> = args
                .iter()
                .filter_map(|arg| eval(arg, env).as_string())
                .collect();
            items.sort_by(|a, b| alphanum_cmp(a, b));
            Value::List(items.into_iter().map(Value::Str).collect())
        }
        "list" => Value::List(args.iter().map(|arg| eval(arg, env)).collect()),
        "title" => string_arg(args, 0, env)
            .map(|s| Value::Str(title_case(&s)))
            .unwrap_or(Value::Null),
        "trim_list" => match eval_arg(args, 0, env) {
            Value::List(items) => Value::List(
                items
                    .into_iter()
                    .filter_map(|item| item.as_string())
                    .map(|item| item.trim().to_owned())
                    .filter(|item| !item.is_empty())
                    .map(Value::Str)
                    .collect(),
            ),
            _ => Value::Null,
        },
        "is_similar" => match (string_arg(args, 0, env), string_arg(args, 1, env)) {
            (Some(a), Some(b)) => Value::Bool(is_similar(&a, &b)),
            _ => Value::Null,
        },
        "URL_encode" => string_arg(args, 0, env)
            .map(|s| Value::Str(url_encode(&s)))
            .unwrap_or(Value::Null),
        "URL_decode" => string_arg(args, 0, env)
            .map(|s| Value::Str(url_decode(&s)))
            .unwrap_or(Value::Null),
        "XML_encode" => string_arg(args, 0, env)
            .map(|s| Value::Str(xml_encode(&s)))
            .unwrap_or(Value::Null),
        "CRC32_checksum" => string_arg(args, 0, env)
            .map(|s| Value::Num(crc32(s.as_bytes()) as f64))
            .unwrap_or(Value::Null),
        "degree_to_radians" => number_arg(args, 0, env)
            .map(|degrees| Value::Num(degrees.to_radians()))
            .unwrap_or(Value::Null),
        "cardinal_to_radians" => string_arg(args, 0, env)
            .and_then(|cardinal| cardinal_to_radians(&cardinal))
            .map(|radians| Value::Num(radians))
            .unwrap_or(Value::Null),
        "count_roles" => match env.prim {
            Prim::Relation(id) => match env.ds.relation(id) {
                Some(relation) => {
                    let roles: Vec<String> =
                        args.iter().filter_map(|arg| eval(arg, env).as_string()).collect();
                    Value::Num(
                        relation
                            .members
                            .iter()
                            .filter(|(_, _, role)| roles.contains(role))
                            .count() as f64,
                    )
                }
                None => Value::Null,
            },
            _ => Value::Num(0.0),
        },
        "parent_osm_id" => match env.parent {
            Some(parent) => Value::Num(prim_id(parent) as f64),
            None => Value::Null,
        },
        "lower" => string_arg(args, 0, env)
            .map(|s| Value::Str(s.to_lowercase()))
            .unwrap_or(Value::Null),
        "upper" => string_arg(args, 0, env)
            .map(|s| Value::Str(s.to_uppercase()))
            .unwrap_or(Value::Null),
        "trim" => string_arg(args, 0, env)
            .map(|s| Value::Str(s.trim().to_string()))
            .unwrap_or(Value::Null),
        "substring" => {
            let Some(text) = string_arg(args, 0, env) else {
                return Value::Null;
            };
            let Some(begin) = number_arg(args, 1, env) else {
                return Value::Null;
            };
            let chars: Vec<char> = text.chars().collect();
            let start = (begin as i64).clamp(0, chars.len() as i64) as usize;
            let end = match number_arg(args, 2, env) {
                Some(end) if end >= 0.0 => (end as i64).clamp(0, chars.len() as i64) as usize,
                Some(end) => (chars.len() as i64 + end as i64).clamp(0, chars.len() as i64) as usize,
                None => chars.len(),
            };
            if start > end {
                return Value::Null;
            }
            Value::Str(chars[start..end].iter().collect())
        }
        "replace" => match (
            string_arg(args, 0, env),
            string_arg(args, 1, env),
            string_arg(args, 2, env),
        ) {
            (Some(text), Some(target), Some(replacement)) => {
                Value::Str(text.replace(&target, &replacement))
            }
            _ => Value::Null,
        },
        // Numbers.
        "mod" => match (number_arg(args, 0, env), number_arg(args, 1, env)) {
            (Some(a), Some(b)) => Value::Num(a % b),
            _ => Value::Null,
        },
        "plus" | "minus" | "times" | "divided_by" => {
            let identity = if name == "times" { 1.0 } else { 0.0 };
            let numbers: Vec<f64> = args
                .iter()
                .filter_map(|arg| eval(arg, env).as_number())
                .collect();
            if numbers.is_empty() {
                return Value::Num(identity);
            }
            let mut result = numbers[0];
            for number in &numbers[1..] {
                result = match name {
                    "plus" => result + number,
                    "minus" => result - number,
                    "times" => result * number,
                    _ => result / number,
                };
            }
            Value::Num(result)
        }
        "abs" => number_arg(args, 0, env)
            .map(|n| Value::Num(n.abs()))
            .unwrap_or(Value::Null),
        "floor" => number_arg(args, 0, env)
            .map(|n| Value::Num(n.floor()))
            .unwrap_or(Value::Null),
        "ceil" => number_arg(args, 0, env)
            .map(|n| Value::Num(n.ceil()))
            .unwrap_or(Value::Null),
        "round" => number_arg(args, 0, env)
            .map(|n| Value::Num(round_java(n)))
            .unwrap_or(Value::Null),
        "sqrt" => number_arg(args, 0, env)
            .map(|n| Value::Num(n.sqrt()))
            .unwrap_or(Value::Null),
        // Comparisons.
        "equal" | "not_equal" => {
            let a = eval_arg(args, 0, env);
            let b = eval_arg(args, 1, env);
            if a.is_null() || b.is_null() {
                return Value::Null;
            }
            let equal = values_equal(&a, &b);
            Value::Bool(if name == "equal" { equal } else { !equal })
        }
        "greater" | "greater_equal" | "less" | "less_equal" => {
            match (number_arg(args, 0, env), number_arg(args, 1, env)) {
                (Some(a), Some(b)) => Value::Bool(match name {
                    "greater" => a > b,
                    "greater_equal" => a >= b,
                    "less" => a < b,
                    _ => a <= b,
                }),
                _ => Value::Null,
            }
        }
        "not" => match eval_arg(args, 0, env).as_bool() {
            Some(value) => Value::Bool(!value),
            None => Value::Null,
        },
        "min" | "max" => {
            let numbers: Vec<f64> = if args.len() == 1 {
                match eval_arg(args, 0, env) {
                    Value::List(items) => items.iter().filter_map(Value::as_number).collect(),
                    other => other.as_number().into_iter().collect(),
                }
            } else {
                args.iter().filter_map(|arg| eval(arg, env).as_number()).collect()
            };
            if numbers.is_empty() {
                return Value::Num(f64::NAN);
            }
            Value::Num(numbers.iter().copied().fold(
                numbers[0],
                |acc, n| if name == "max" { acc.max(n) } else { acc.min(n) },
            ))
        }
        "any" => args
            .iter()
            .map(|arg| eval(arg, env))
            .find(|value| !value.is_null())
            .unwrap_or(Value::Null),
        // Conversions.
        "to_boolean" => match eval_arg(args, 0, env).as_string() {
            Some(s) => Value::Bool(!(s.is_empty()
                || s == "false"
                || s == "no"
                || s == "0"
                || s == "0.0")),
            None => Value::Null,
        },
        "to_int" | "to_long" | "to_byte" | "to_short" => number_arg(args, 0, env)
            .map(|n| Value::Num(n.trunc()))
            .unwrap_or(Value::Null),
        "to_double" | "to_float" => number_arg(args, 0, env)
            .map(Value::Num)
            .unwrap_or(Value::Null),
        // Environment accessors.
        "eval" => eval_arg(args, 0, env),
        "index" => match env.index {
            Some(index) => Value::Num((index + 1) as f64),
            None => Value::Null,
        },
        "role" => {
            let role = env.parent.and_then(|parent| match (parent, env.prim) {
                (Prim::Relation(rid), child) => env
                    .ds
                    .relation(rid)
                    .and_then(|relation| {
                        relation
                            .members
                            .iter()
                            .find(|(kind, id, _)| prim_matches(child, kind, *id))
                            .map(|(_, _, role)| role.clone())
                    }),
                _ => None,
            });
            role.map(Value::Str).unwrap_or(Value::Null)
        }
        "is_right_hand_traffic" => {
            Value::Bool(is_right_hand_traffic(env.ds, env.prim))
        }
        "inside" | "outside" => match string_arg(args, 0, env) {
            Some(codes) => {
                let inside = inside_territory(env.ds, env.prim, &codes);
                Value::Bool(if name == "inside" { inside } else { !inside })
            }
            None => Value::Null,
        },
        "is_clockwise" | "is_anticlockwise" => match way_is_clockwise(env.ds, env.prim) {
            Some(clockwise) => Value::Bool(if name == "is_clockwise" {
                clockwise
            } else {
                !clockwise
            }),
            None => Value::Bool(false),
        },
        "areasize" => match way_or_multipolygon_area(env.ds, env.prim) {
            Some(area) => Value::Num(area),
            None => Value::Null,
        },
        "waylength" => match way_length(env.ds, env.prim) {
            Some(length) => Value::Num(length),
            None => Value::Null,
        },
        "siunit_length" => match string_arg(args, 0, env) {
            Some(text) => match unit_to_meter(&text) {
                Some(meters) => Value::Str(crate::mapcss::data::java_double_to_string(meters)),
                None => Value::Null,
            },
            None => Value::Null,
        },
        "convert_primitive_to_string" => match eval_arg(args, 0, env) {
            Value::Prim(prim) => Value::Str(prim_to_string(prim)),
            _ => Value::Null,
        },
        "convert_primitives_to_string" => match eval_arg(args, 0, env) {
            Value::List(items) => Value::List(
                items
                    .into_iter()
                    .filter_map(|item| match item {
                        Value::Prim(prim) => Some(Value::Str(prim_to_string(prim))),
                        _ => None,
                    })
                    .collect(),
            ),
            _ => Value::Null,
        },
        "regexp_test" => match (string_arg(args, 0, env), string_arg(args, 1, env)) {
            (Some(pattern), Some(text)) => super::regex(&pattern)
                .map(|regex| Value::Bool(regex.is_match(&text).unwrap_or(false)))
                .unwrap_or(Value::Null),
            _ => Value::Null,
        },
        "regexp_match" => {
            match (
                string_arg(args, 0, env),
                string_arg(args, 1, env),
                string_arg(args, 2, env),
            ) {
                (Some(pattern), Some(text), Some(replacement)) => {
                    super::regex(&pattern)
                        .map(|regex| {
                            Value::Str(
                                regex
                                    .replace(&text, replacement.as_str())
                                    .into_owned(),
                            )
                        })
                        .unwrap_or(Value::Null)
                }
                _ => Value::Null,
            }
        }
        _ => Value::Null,
    }
}

/// The numeric id of a primitive, ignoring its kind.
fn prim_id(prim: Prim) -> i64 {
    match prim {
        Prim::Node(id) | Prim::Way(id) | Prim::Relation(id) => id,
    }
}

/// Title case like JOSM's `Functions.title`: words start upper, the rest lower.
fn title_case(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut capitalize_next = true;
    for ch in text.chars() {
        if ch.is_whitespace() {
            capitalize_next = true;
            out.push(ch);
        } else if capitalize_next {
            out.extend(ch.to_uppercase());
            capitalize_next = false;
        } else {
            out.extend(ch.to_lowercase());
        }
    }
    out
}

/// `Utils.isSimilar`: Levenshtein distance 1-2, or equal ignoring case/accent.
fn is_similar(a: &str, b: &str) -> bool {
    let distance = levenshtein(a, b);
    if distance > 2 && a.chars().count() == b.chars().count() {
        deaccent(a).eq_ignore_ascii_case(&deaccent(b))
    } else {
        distance > 0 && distance <= 2
    }
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            current[j + 1] = (previous[j] + cost)
                .min(previous[j + 1] + 1)
                .min(current[j] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

/// A small Latin accent folding, the part of Java's NFD normalizer that
/// matters for tag comparisons.
fn deaccent(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            'à'..='å' => 'a',
            'À'..='Å' => 'A',
            'è'..='ë' => 'e',
            'È'..='Ë' => 'E',
            'ì'..='ï' => 'i',
            'Ì'..='Ï' => 'I',
            'ò'..='ö' => 'o',
            'Ò'..='Ö' => 'O',
            'ù'..='ü' => 'u',
            'Ù'..='Ü' => 'U',
            'ç' => 'c',
            'Ç' => 'C',
            'ñ' => 'n',
            'Ñ' => 'N',
            _ => ch,
        })
        .collect()
}

/// Java `URLEncoder.encode(s, UTF_8)` (form encoding: space is `+`).
fn url_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'*' | b'_' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Java `URLDecoder.decode(s, UTF_8)`; malformed input is returned unchanged.
fn url_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' => {
                if index + 2 >= bytes.len() {
                    return text.to_owned();
                }
                // `get` refuses a range that splits a multi-byte character.
                let hex = text.get(index + 1..index + 3);
                match hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                    Some(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    None => return text.to_owned(),
                }
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `XmlWriter.encode`: the five XML entities plus escaped whitespace.
fn xml_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '&' => out.push_str("&amp;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            '\t' => out.push_str("&#x9;"),
            other => out.push(other),
        }
    }
    out
}

/// The CRC-32 (IEEE) checksum Java's `CRC32` returns.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// `RotationAngle.parseCardinalRotation`: compass point to radians.
fn cardinal_to_radians(cardinal: &str) -> Option<f64> {
    let degrees: f64 = match cardinal.to_ascii_lowercase().as_str() {
        "n" | "north" => 0.0,
        "ne" | "northeast" => 45.0,
        "e" | "east" => 90.0,
        "se" | "southeast" => 135.0,
        "s" | "south" => 180.0,
        "sw" | "southwest" => 225.0,
        "w" | "west" => 270.0,
        "nw" | "northwest" => 315.0,
        _ => return None,
    };
    Some(degrees.to_radians())
}

fn prim_matches(prim: Prim, kind: &str, id: i64) -> bool {
    match (prim, kind) {
        (Prim::Node(prim_id), "node") => prim_id == id,
        (Prim::Way(prim_id), "way") => prim_id == id,
        (Prim::Relation(prim_id), "relation") => prim_id == id,
        _ => false,
    }
}

/// `Functions.equal`: compare directly, then after converting each side to the other's type.
fn values_equal(a: &Value, b: &Value) -> bool {
    if std::mem::discriminant(a) == std::mem::discriminant(b) {
        return a == b;
    }
    let a_as_b = convert_like(a, b);
    if a_as_b.as_ref() == Some(b) {
        return true;
    }
    let b_as_a = convert_like(b, a);
    b_as_a.as_ref() == Some(a)
}

fn convert_like(value: &Value, target: &Value) -> Option<Value> {
    match target {
        Value::Str(_) => value.as_string().map(Value::Str),
        Value::Num(_) => value.as_number().map(Value::Num),
        Value::Bool(_) => value.as_bool().map(Value::Bool),
        _ => None,
    }
}

/// Java `Math.round(float)`: floor(x + 0.5) for positive, and the same rule for negatives.
fn round_java(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// A natural-order comparison close to JOSM's `AlphanumComparator`.
pub fn alphanum_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let mut a_chars = a.chars().peekable();
    let mut b_chars = b.chars().peekable();
    loop {
        match (a_chars.peek(), b_chars.peek()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(&ca), Some(&cb)) => {
                if ca.is_ascii_digit() && cb.is_ascii_digit() {
                    let mut na = String::new();
                    while a_chars.peek().is_some_and(char::is_ascii_digit) {
                        na.push(a_chars.next().unwrap());
                    }
                    let mut nb = String::new();
                    while b_chars.peek().is_some_and(char::is_ascii_digit) {
                        nb.push(b_chars.next().unwrap());
                    }
                    let va = na.trim_start_matches('0');
                    let vb = nb.trim_start_matches('0');
                    let order = va.len().cmp(&vb.len()).then_with(|| va.cmp(vb));
                    if order != std::cmp::Ordering::Equal {
                        return order;
                    }
                } else {
                    a_chars.next();
                    b_chars.next();
                    let order = ca.cmp(&cb);
                    if order != std::cmp::Ordering::Equal {
                        return order;
                    }
                }
            }
        }
    }
}

/// `Utils.unitToMeter`: parse a length such as `3`, `3 m`, `5'6"` into meters.
pub fn unit_to_meter(text: &str) -> Option<f64> {
    let text = text.replace(' ', "").replace(',', ".");
    if let Some(meters) = parse_simple_length(&text) {
        return Some(meters);
    }
    parse_feet_inches(&text)
}

fn parse_simple_length(text: &str) -> Option<f64> {
    let mut number_end = 0;
    let bytes = text.as_bytes();
    let mut index = 0;
    if bytes.get(index) == Some(&b'-') {
        index += 1;
    }
    while index < bytes.len() && (bytes[index].is_ascii_digit() || bytes[index] == b'.') {
        index += 1;
        number_end = index;
    }
    if number_end == 0 {
        return None;
    }
    let number: f64 = text[..number_end].parse().ok()?;
    let unit = &text[number_end..];
    let factor = match unit {
        "" | "m" => 1.0,
        "cm" => 0.01,
        "mm" => 0.001,
        "km" => 1000.0,
        "nmi" => 1852.0,
        "mi" => 1609.344,
        "ft" | "'" => 0.3048,
        "in" | "\"" => 0.0254,
        _ => return None,
    };
    Some(number * factor)
}

fn parse_feet_inches(text: &str) -> Option<f64> {
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, text),
    };
    let (feet_text, rest) = rest.split_once(['\'', 'f'])?;
    let feet: f64 = feet_text.parse().ok()?;
    // "ft" leaves a 't' behind; strip the unit word.
    let rest = rest.trim_start_matches('t');
    let rest = rest.trim_end_matches(['"', 'i', 'n']);
    let inches: f64 = if rest.is_empty() { 0.0 } else { rest.parse().ok()? };
    Some(sign * (feet * 0.3048 + inches * 0.0254))
}

/// The great-circle length of a way in meters (JOSM's `Way.getLength`).
pub fn way_length(ds: &DataSet, prim: Prim) -> Option<f64> {
    let Prim::Way(id) = prim else {
        return None;
    };
    let way = ds.way(id)?;
    let mut total = 0.0;
    for pair in way.nodes.windows(2) {
        let (Some(a), Some(b)) = (ds.node(pair[0]), ds.node(pair[1])) else {
            return None;
        };
        total += crate::mapcss::data::great_circle_distance(a.lat, a.lon, b.lat, b.lon);
    }
    Some(total)
}

/// The area of a closed way or multipolygon in square meters (`Geometry.computeArea`).
pub fn way_or_multipolygon_area(ds: &DataSet, prim: Prim) -> Option<f64> {
    match prim {
        Prim::Way(id) => {
            let way = ds.way(id)?;
            if !way.is_closed() {
                return None;
            }
            Some(spherical_ring_area(ds, &way.nodes)?)
        }
        Prim::Relation(id) => {
            let relation = ds.relation(id)?;
            if relation.tags.get("type") != Some("multipolygon") {
                return None;
            }
            let mut outer = 0.0;
            let mut inner = 0.0;
            for (kind, member, role) in &relation.members {
                if kind != "way" {
                    return None;
                }
                let way = ds.way(*member)?;
                let area = spherical_ring_area(ds, &way.nodes)?;
                if role == "inner" {
                    inner += area;
                } else {
                    outer += area;
                }
            }
            Some(outer - inner)
        }
        Prim::Node(_) => None,
    }
}

/// Absolute spherical polygon area of a closed ring in square meters.
fn spherical_ring_area(ds: &DataSet, nodes: &[i64]) -> Option<f64> {
    if nodes.len() < 3 {
        return None;
    }
    const RADIUS: f64 = 6_378_137.0;
    let mut total = 0.0;
    for pair in nodes.windows(2) {
        let (Some(a), Some(b)) = (ds.node(pair[0]), ds.node(pair[1])) else {
            return None;
        };
        total += (b.lon - a.lon).to_radians()
            * (2.0 + a.lat.to_radians().sin() + b.lat.to_radians().sin());
    }
    Some((total * RADIUS * RADIUS / 2.0).abs())
}

/// The lon/lat shoelace orientation; `true` when clockwise.
pub fn ring_is_clockwise(ds: &DataSet, nodes: &[i64]) -> Option<bool> {
    if nodes.len() < 3 {
        return None;
    }
    let mut area2 = 0.0;
    for pair in nodes.windows(2) {
        let (Some(a), Some(b)) = (ds.node(pair[0]), ds.node(pair[1])) else {
            return None;
        };
        area2 += a.lon * b.lat - b.lon * a.lat;
    }
    Some(area2 < 0.0)
}

/// `Functions.is_clockwise`: a closed way by its ring orientation, an open way by the
/// orientation of its first, second and last node.
pub fn way_is_clockwise(ds: &DataSet, prim: Prim) -> Option<bool> {
    let Prim::Way(id) = prim else {
        return None;
    };
    let way = ds.way(id)?;
    if way.is_closed() {
        return ring_is_clockwise(ds, &way.nodes);
    }
    if way.nodes.len() > 2 {
        let first = ds.node(way.nodes[0])?;
        let second = ds.node(way.nodes[1])?;
        let last = ds.node(*way.nodes.last()?)?;
        // Geometry.angleIsClockwise(a, b, c) on lon/lat.
        let angle = (second.lon - first.lon) * (last.lat - first.lat)
            - (second.lat - first.lat) * (last.lon - first.lon);
        return Some(angle < 0.0);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapcss::data::{Node, Tags, Way};

    fn dataset() -> DataSet {
        let mut ds = DataSet::default();
        ds.nodes.push(Node {
            id: 1,
            lon: 0.0,
            lat: 0.0,
            tags: Tags::new(),
        });
        ds.nodes.push(Node {
            id: 2,
            lon: 1.0,
            lat: 0.0,
            tags: Tags::new(),
        });
        let mut way_tags = Tags::new();
        way_tags.put("highway", "residential");
        way_tags.put("lanes", "2");
        ds.ways.push(Way {
            id: 10,
            nodes: vec![1, 2],
            tags: way_tags,
        });
        ds
    }

    fn env<'a>(ds: &'a DataSet, prim: Prim) -> EvalEnv<'a> {
        EvalEnv::new(ds, prim)
    }

    fn eval_text(ds: &DataSet, prim: Prim, text: &str) -> Value {
        let expr = parse(text).unwrap_or_else(|| panic!("{text} did not parse"));
        eval(&expr, &env(ds, prim))
    }

    #[test]
    fn parses_literals_calls_and_operators() {
        assert!(matches!(parse("tag(\"a\")"), Some(Expr::Call(_, _))));
        assert!(matches!(parse("1 + 2 * 3"), Some(Expr::Call(_, _))));
        assert!(parse("tag(").is_none());
        assert!(parse("1 +").is_none());
        assert!(matches!(parse("(1)").as_ref(), Some(Expr::Literal(Value::Num(n))) if *n == 1.0));
    }

    #[test]
    fn malformed_expressions_never_panic() {
        let ds = dataset();
        let environment = env(&ds, Prim::Way(10));
        for text in [
            "",
            "(",
            ")",
            "()",
            "1 +",
            "+ 1",
            "tag(",
            "tag(\"a\"",
            "tag(\"a\",)",
            "1 ? 2",
            "1 ? 2 :",
            "\"unterminated",
            "\\",
            "get(list(1), 999)",
            "get(list(1), -1)",
            "substring(\"abc\", 2, 1)",
            "tag(\"\u{0}\")",
            "1/0",
            "mod(1, 0)",
        ] {
            if let Some(expr) = parse(text) {
                let _ = eval(&expr, &environment);
            }
        }
    }

    #[test]
    fn deeply_nested_expressions_are_rejected_instead_of_overflowing() {
        let deep_parens = format!("{}1{}", "(".repeat(100_000), ")".repeat(100_000));
        assert!(parse(&deep_parens).is_none());
        let deep_calls = format!("{}1{}", "tag(".repeat(100_000), ")".repeat(100_000));
        assert!(parse(&deep_calls).is_none());
        let deep_not = format!("{}1", "!".repeat(100_000));
        assert!(parse(&deep_not).is_none());
        let deep_negation = format!("{}1", "-".repeat(100_000));
        assert!(parse(&deep_negation).is_none());
        assert!(parse("((1 + 2) * 3)").is_some());
    }

    #[test]
    fn url_decode_leaves_malformed_non_ascii_escapes_alone() {
        assert_eq!(url_decode("%"), "%");
        assert_eq!(url_decode("%2"), "%2");
        assert_eq!(url_decode("%zz"), "%zz");
        assert_eq!(url_decode("%\u{20ac}"), "%\u{20ac}");
        assert_eq!(url_decode("a%20b"), "a b");
        assert_eq!(url_decode("%C3%A9"), "é");
    }

    #[test]
    fn evaluates_tag_and_missing_tag() {
        let ds = dataset();
        assert_eq!(
            eval_text(&ds, Prim::Way(10), "tag(\"lanes\")"),
            Value::Str("2".to_string())
        );
        assert_eq!(eval_text(&ds, Prim::Way(10), "tag(\"nope\")"), Value::Null);
    }

    #[test]
    fn bare_identifiers_are_keyword_strings() {
        let ds = dataset();
        assert_eq!(eval_text(&ds, Prim::Way(10), "maxspeed"), Value::Str("maxspeed".to_string()));
    }

    #[test]
    fn evaluates_the_extended_function_set() {
        let ds = dataset();
        let way = Prim::Way(10);
        assert_eq!(
            eval_text(&ds, way, "title(\"main STREET\")"),
            Value::Str("Main Street".to_owned())
        );
        assert!(eval_text(&ds, way, "is_similar(\"Cafe\", \"Café\")").truthy());
        assert!(!eval_text(&ds, way, "is_similar(\"Cafe\", \"Restaurant\")").truthy());
        assert_eq!(
            eval_text(&ds, way, "URL_encode(\"a b&c\")"),
            Value::Str("a+b%26c".to_owned())
        );
        assert_eq!(
            eval_text(&ds, way, "URL_decode(\"a+b%26c\")"),
            Value::Str("a b&c".to_owned())
        );
        assert_eq!(
            eval_text(&ds, way, "XML_encode(\"<a&b>\")"),
            Value::Str("&lt;a&amp;b&gt;".to_owned())
        );
        assert_eq!(
            eval_text(&ds, way, "CRC32_checksum(\"hello\")"),
            Value::Num(907_060_870.0)
        );
        assert_eq!(
            eval_text(&ds, way, "degree_to_radians(180)"),
            Value::Num(std::f64::consts::PI)
        );
        assert_eq!(
            eval_text(&ds, way, "cardinal_to_radians(\"east\")"),
            Value::Num(std::f64::consts::FRAC_PI_2)
        );
        assert_eq!(eval_text(&ds, way, "cardinal_to_radians(\"nowhere\")"), Value::Null);
        assert_eq!(
            eval_text(&ds, way, "trim_list(split(\",\", \" a , ,b \"))"),
            Value::List(vec![Value::Str("a".to_owned()), Value::Str("b".to_owned())])
        );
        assert_eq!(
            eval_text(&ds, way, "sort(\"b\", \"a\")"),
            Value::List(vec![Value::Str("a".to_owned()), Value::Str("b".to_owned())])
        );
        assert_eq!(
            eval_text(&ds, way, "list(\"a\", 1)"),
            Value::List(vec![Value::Str("a".to_owned()), Value::Num(1.0)])
        );
    }

    #[test]
    fn count_roles_and_parent_osm_id_use_the_link_environment() {
        let mut ds = dataset();
        ds.relations.push(crate::mapcss::data::Relation {
            id: 5,
            members: vec![
                ("node".to_owned(), 1, "stop".to_owned()),
                ("node".to_owned(), 2, "platform".to_owned()),
                ("node".to_owned(), 2, "stop".to_owned()),
            ],
            tags: Tags::new(),
        });
        let relation = Prim::Relation(5);
        assert_eq!(
            eval_text(&ds, relation, "count_roles(\"stop\")"),
            Value::Num(2.0)
        );
        assert_eq!(
            eval_text(&ds, relation, "count_roles(\"stop\", \"platform\")"),
            Value::Num(3.0)
        );
        let expr = parse("parent_osm_id()").unwrap();
        let mut link_env = env(&ds, Prim::Node(1));
        link_env.parent = Some(Prim::Way(10));
        assert_eq!(eval(&expr, &link_env), Value::Num(10.0));
        assert_eq!(eval(&expr, &env(&ds, Prim::Node(1))), Value::Null);
    }

    #[test]
    fn evaluates_mod_and_comparisons() {
        let ds = dataset();
        assert_eq!(eval_text(&ds, Prim::Way(10), "mod(tag(\"lanes\"), 2)"), Value::Num(0.0));
        assert!(eval_text(&ds, Prim::Way(10), "mod(tag(\"lanes\"), 2) = 0").truthy());
        assert!(!eval_text(&ds, Prim::Way(10), "mod(tag(\"lanes\"), 2) = 1").truthy());
        assert!(eval_text(&ds, Prim::Way(10), "tag(\"lanes\") = 2").truthy());
        assert!(eval_text(&ds, Prim::Way(10), "tag(\"lanes\") > 1").truthy());
    }

    #[test]
    fn missing_operands_make_comparisons_null() {
        let ds = dataset();
        assert!(!eval_text(&ds, Prim::Way(10), "tag(\"nope\") != \"x\"").truthy());
        assert_eq!(eval_text(&ds, Prim::Way(10), "tag(\"nope\") != \"x\""), Value::Null);
    }

    #[test]
    fn logical_operators_convert_to_boolean() {
        let ds = dataset();
        assert!(eval_text(&ds, Prim::Way(10), "tag(\"lanes\") && tag(\"highway\")").truthy());
        assert!(!eval_text(&ds, Prim::Way(10), "tag(\"nope\") && tag(\"highway\")").truthy());
        assert!(eval_text(&ds, Prim::Way(10), "tag(\"nope\") || tag(\"highway\")").truthy());
        assert!(eval_text(&ds, Prim::Way(10), "!tag(\"nope\")").is_null());
        assert!(eval_text(&ds, Prim::Way(10), "!tag(\"highway\")").as_bool() == Some(false));
    }

    #[test]
    fn cond_selects_a_branch() {
        let ds = dataset();
        assert_eq!(
            eval_text(&ds, Prim::Way(10), "tag(\"highway\") ? \"yes\" : \"no\""),
            Value::Str("yes".to_string())
        );
    }

    #[test]
    fn split_and_get_index_a_list() {
        let ds = dataset();
        assert_eq!(
            eval_text(&ds, Prim::Way(10), "get(split(\" \", \"30 km/h\"), 0)"),
            Value::Str("30".to_string())
        );
        assert_eq!(eval_text(&ds, Prim::Way(10), "get(split(\" \", \"a b\"), 5)"), Value::Null);
        assert_eq!(eval_text(&ds, Prim::Way(10), "count(split(\" \", \"a b\"))"), Value::Num(2.0));
    }

    #[test]
    fn parent_tag_uses_the_matched_parent() {
        let ds = dataset();
        let mut e = env(&ds, Prim::Node(1));
        e.parent = Some(Prim::Way(10));
        let expr = parse("parent_tag(\"highway\")").unwrap();
        assert_eq!(eval(&expr, &e), Value::Str("residential".to_string()));
    }

    #[test]
    fn parent_tag_falls_back_to_referrers() {
        let ds = dataset();
        assert_eq!(
            eval_text(&ds, Prim::Node(1), "parent_tag(\"highway\")"),
            Value::Str("residential".to_string())
        );
    }

    #[test]
    fn parent_osm_primitives_are_countable() {
        let ds = dataset();
        assert_eq!(
            eval_text(&ds, Prim::Node(1), "count(parent_osm_primitives(\"highway\"))"),
            Value::Num(1.0)
        );
    }

    #[test]
    fn siunit_length_converts_units() {
        let ds = dataset();
        assert_eq!(eval_text(&ds, Prim::Way(10), "siunit_length(\"3 km\")"), Value::Str("3000.0".to_string()));
        assert_eq!(eval_text(&ds, Prim::Way(10), "siunit_length(\"nope\")"), Value::Null);
    }

    #[test]
    fn waylength_sums_great_circle_distances() {
        let ds = dataset();
        let length = way_length(&ds, Prim::Way(10)).unwrap();
        // One degree of longitude at the equator on WGS84.
        assert!((length - 111_319.49).abs() < 1.0, "{length}");
    }

    #[test]
    fn has_tag_key_checks_presence() {
        let ds = dataset();
        assert!(eval_text(&ds, Prim::Way(10), "has_tag_key(\"lanes\")").truthy());
        assert!(!eval_text(&ds, Prim::Way(10), "has_tag_key(\"nope\")").truthy());
    }

    #[test]
    fn tag_regex_collects_values_of_matching_keys() {
        let ds = dataset();
        assert_eq!(
            eval_text(&ds, Prim::Way(10), "tag_regex(\"^la\")"),
            Value::List(vec![Value::Str("2".to_string())])
        );
    }

    #[test]
    fn inside_and_outside_use_territory_boundaries() {
        let mut ds = DataSet::default();
        ds.nodes.push(Node {
            id: 1,
            lon: 13.405,
            lat: 52.52,
            tags: Tags::new(),
        });
        ds.nodes.push(Node {
            id: 2,
            lon: 2.3522,
            lat: 48.8566,
            tags: Tags::new(),
        });
        assert!(eval_text(&ds, Prim::Node(1), "inside(\"DE\")").truthy());
        assert!(!eval_text(&ds, Prim::Node(1), "inside(\"FR\")").truthy());
        assert!(eval_text(&ds, Prim::Node(1), "outside(\"FR\")").truthy());
        assert!(eval_text(&ds, Prim::Node(2), "inside(\"FR\")").truthy());
        assert!(!eval_text(&ds, Prim::Node(1), "inside(\"XX\")").truthy());
    }

    #[test]
    fn right_hand_traffic_uses_left_driving_boundaries() {
        let mut ds = DataSet::default();
        ds.nodes.push(Node {
            id: 1,
            lon: 13.405,
            lat: 52.52,
            tags: Tags::new(),
        });
        ds.nodes.push(Node {
            id: 2,
            lon: -0.1276,
            lat: 51.5072,
            tags: Tags::new(),
        });
        assert!(is_right_hand_traffic(&ds, Prim::Node(1)));
        assert!(!is_right_hand_traffic(&ds, Prim::Node(2)));
    }
}
