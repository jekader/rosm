//! OSM PBF (Protocolbuffer Binary Format) reader and writer.
//!
//! Implements the `osmformat.proto`/`fileformat.proto` subset used by OSM extracts:
//! `OSMHeader` and `OSMData` blobs, string tables, dense and non-dense nodes, ways and
//! relations, with zlib-compressed blobs on read and raw or stored-zlib blobs on write.
//! Metadata covers version, visible, timestamp, user/uid and changeset. Nodes without any
//! metadata are written as one DenseNodes block; nodes that carry metadata stay individual
//! Node messages so absent metadata does not come back as epoch 0.

use std::collections::HashMap;
use std::io;
use std::path::Path;

use crate::inflate::{zlib_decompress, zlib_store};
use crate::model::{Bounds, DataSet, Member, Node, OsmMeta, Relation, Tags, Way};

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

pub fn read_file(path: &Path) -> io::Result<DataSet> {
    let bytes = std::fs::read(path)?;
    read_bytes(&bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

pub fn write_file(path: &Path, data: &DataSet) -> io::Result<()> {
    std::fs::write(path, write_bytes(data))
}

/// Collects primitives in file order before they are sorted into the data
/// set. Inserting every one into a `BTreeMap` while parsing pays a rebalance
/// per primitive; collecting and building the maps once is O(n log n) with
/// far fewer allocations.
#[derive(Default)]
struct DataBuilder {
    nodes: Vec<Node>,
    ways: Vec<Way>,
    relations: Vec<Relation>,
    /// `HeaderBlock.bbox` from the OSMHeader blob, in OSM precision degrees.
    bounds: Option<Bounds>,
}

impl DataBuilder {
    fn insert_node(&mut self, node: Node) {
        self.nodes.push(node);
    }

    fn insert_way(&mut self, way: Way) {
        self.ways.push(way);
    }

    fn insert_relation(&mut self, relation: Relation) {
        self.relations.push(relation);
    }

    fn finish(self) -> DataSet {
        let node_order = self.nodes.iter().map(|node| node.id).collect();
        let way_order = self.ways.iter().map(|way| way.id).collect();
        let relation_order = self.relations.iter().map(|relation| relation.id).collect();
        DataSet {
            nodes: self.nodes.into_iter().map(|node| (node.id, node)).collect(),
            ways: self.ways.into_iter().map(|way| (way.id, way)).collect(),
            relations: self
                .relations
                .into_iter()
                .map(|relation| (relation.id, relation))
                .collect(),
            bounds: self.bounds,
            node_order,
            way_order,
            relation_order,
        }
    }
}

pub fn read_bytes(input: &[u8]) -> Result<DataSet, String> {
    let mut data = DataBuilder::default();
    let mut position = 0usize;
    while position < input.len() {
        if position + 4 > input.len() {
            return Err("truncated PBF blob header length".to_string());
        }
        // The slice is exactly four bytes because of the check above.
        let header_length =
            u32::from_be_bytes(input[position..position + 4].try_into().expect("4 bytes")) as usize;
        position += 4;
        if header_length > input.len() - position {
            return Err("truncated PBF blob header".to_string());
        }
        let header = &input[position..position + header_length];
        position += header_length;

        let mut cursor = Cursor::new(header);
        let mut kind = String::new();
        let mut data_size = 0usize;
        while !cursor.done() {
            let (field, wire) = cursor.key()?;
            match (field, wire) {
                (1, 2) => kind = String::from_utf8_lossy(cursor.bytes()?).into_owned(),
                (3, 0) => data_size = cursor.varint()? as usize,
                _ => cursor.skip(wire)?,
            }
        }
        if data_size > input.len() - position {
            return Err("truncated PBF blob".to_string());
        }
        let blob = &input[position..position + data_size];
        position += data_size;

        match kind.as_str() {
            "OSMHeader" => {
                let block = decode_blob(blob)?;
                data.bounds = check_header(&block)?;
            }
            "OSMData" => {
                let block = decode_blob(blob)?;
                parse_primitive_block(&block, &mut data)?;
            }
            _ => {}
        }
    }
    Ok(data.finish())
}

pub fn write_bytes(data: &DataSet) -> Vec<u8> {
    let mut out = Vec::new();
    let mut header = Vec::new();
    if let Some(bounds) = data.bounds {
        let mut bbox = Vec::new();
        encode_zigzag_field(&mut bbox, 1, (bounds.min_lon * 1e9).round() as i64);
        encode_zigzag_field(&mut bbox, 2, (bounds.max_lon * 1e9).round() as i64);
        encode_zigzag_field(&mut bbox, 3, (bounds.max_lat * 1e9).round() as i64);
        encode_zigzag_field(&mut bbox, 4, (bounds.min_lat * 1e9).round() as i64);
        encode_bytes_field(&mut header, 1, &bbox);
    }
    encode_bytes_field(&mut header, 4, b"OsmSchema-V0.6");
    encode_bytes_field(&mut header, 4, b"DenseNodes");
    encode_bytes_field(&mut header, 16, b"ROSM");
    write_blob(&mut out, "OSMHeader", &header);

    let block = encode_primitive_block(data);
    write_blob(&mut out, "OSMData", &block);
    out
}

// ---------------------------------------------------------------------------
// Blob container
// ---------------------------------------------------------------------------

fn write_blob(out: &mut Vec<u8>, kind: &str, payload: &[u8]) {
    let compressed = zlib_store(payload);
    let mut blob = Vec::new();
    // zlib_data (field 3) and raw_size (field 2).
    encode_varint_field(&mut blob, 2, payload.len() as u64);
    encode_bytes_field(&mut blob, 3, &compressed);

    let mut header = Vec::new();
    encode_bytes_field(&mut header, 1, kind.as_bytes());
    encode_varint_field(&mut header, 3, blob.len() as u64);

    out.extend_from_slice(&(header.len() as u32).to_be_bytes());
    out.extend_from_slice(&header);
    out.extend_from_slice(&blob);
}

fn decode_blob(blob: &[u8]) -> Result<Vec<u8>, String> {
    let mut cursor = Cursor::new(blob);
    let mut raw: Option<&[u8]> = None;
    let mut zlib: Option<&[u8]> = None;
    while !cursor.done() {
        let (field, wire) = cursor.key()?;
        match (field, wire) {
            (1, 2) => raw = Some(cursor.bytes()?),
            (3, 2) => zlib = Some(cursor.bytes()?),
            _ => cursor.skip(wire)?,
        }
    }
    if let Some(raw) = raw {
        return Ok(raw.to_vec());
    }
    if let Some(zlib) = zlib {
        return zlib_decompress(zlib);
    }
    Err("unsupported PBF blob compression (expected raw or zlib)".to_string())
}

fn check_header(block: &[u8]) -> Result<Option<Bounds>, String> {
    let mut cursor = Cursor::new(block);
    let mut bounds = None;
    while !cursor.done() {
        let (field, wire) = cursor.key()?;
        match (field, wire) {
            (1, 2) => bounds = parse_header_bbox(&cursor.bytes()?)?,
            (4, 2) => {
                let feature = String::from_utf8_lossy(cursor.bytes()?).into_owned();
                if !matches!(
                    feature.as_str(),
                    "OsmSchema-V0.6" | "DenseNodes" | "HistoricalInformation"
                ) {
                    return Err(format!("unsupported PBF required feature '{feature}'"));
                }
            }
            _ => cursor.skip(wire)?,
        }
    }
    Ok(bounds)
}

/// Decodes `HeaderBlock.bbox` (`HeaderBBox`): `left`/`right`/`top`/`bottom` in
/// nanodegrees. `top` is the northern edge, `bottom` the southern one.
fn parse_header_bbox(block: &[u8]) -> Result<Option<Bounds>, String> {
    let mut cursor = Cursor::new(block);
    let mut left = None;
    let mut right = None;
    let mut top = None;
    let mut bottom = None;
    while !cursor.done() {
        let (field, wire) = cursor.key()?;
        match (field, wire) {
            (1, 0) => left = Some(cursor.zigzag()?),
            (2, 0) => right = Some(cursor.zigzag()?),
            (3, 0) => top = Some(cursor.zigzag()?),
            (4, 0) => bottom = Some(cursor.zigzag()?),
            _ => cursor.skip(wire)?,
        }
    }
    let (Some(left), Some(right), Some(top), Some(bottom)) = (left, right, top, bottom) else {
        // A partial bbox is malformed; like JOSM, ignore it rather than fail the
        // whole read, so the data is still usable.
        return Ok(None);
    };
    Ok(Some(Bounds {
        min_lat: bottom as f64 * 1e-9,
        min_lon: left as f64 * 1e-9,
        max_lat: top as f64 * 1e-9,
        max_lon: right as f64 * 1e-9,
    }))
}

// ---------------------------------------------------------------------------
// PrimitiveBlock encoding
// ---------------------------------------------------------------------------

struct StringTable {
    values: Vec<String>,
    index: HashMap<String, u32>,
}

impl StringTable {
    fn new() -> Self {
        let mut table = Self {
            values: vec![String::new()],
            index: HashMap::new(),
        };
        table.index.insert(String::new(), 0);
        table
    }

    fn intern(&mut self, value: &str) -> u32 {
        if let Some(index) = self.index.get(value) {
            return *index;
        }
        let index = self.values.len() as u32;
        self.values.push(value.to_string());
        self.index.insert(value.to_string(), index);
        index
    }
}

fn encode_primitive_block(data: &DataSet) -> Vec<u8> {
    let mut table = StringTable::new();
    let mut group = Vec::new();

    let mut nodes: Vec<&Node> = data
        .nodes
        .values()
        .filter(|node| !node.deleted || node.id > 0)
        .collect();
    nodes.sort_by(|a, b| crate::model::by_id(*a, *b));
    let mut plain = Vec::new();
    for node in nodes {
        if has_metadata(&node.meta, node.deleted) {
            let mut message = Vec::new();
            encode_zigzag_field(&mut message, 1, node.id);
            let (keys, values) = intern_tags(&mut table, &node.tags);
            encode_packed_field(&mut message, 2, &keys);
            encode_packed_field(&mut message, 3, &values);
            encode_info_field(&mut message, node.id, &node.meta, node.deleted, &mut table);
            encode_zigzag_field(&mut message, 8, coord_to_raw(node.lat));
            encode_zigzag_field(&mut message, 9, coord_to_raw(node.lon));
            encode_bytes_field(&mut group, 1, &message);
        } else {
            plain.push(node);
        }
    }
    if !plain.is_empty() {
        encode_dense_nodes(&plain, &mut table, &mut group);
    }

    let mut ways: Vec<&Way> = data
        .ways
        .values()
        .filter(|way| !way.deleted || way.id > 0)
        .collect();
    ways.sort_by(|a, b| crate::model::by_id(*a, *b));
    for way in ways {
        let mut message = Vec::new();
        encode_varint_field(&mut message, 1, way.id as u64);
        let (keys, values) = intern_tags(&mut table, &way.tags);
        encode_packed_field(&mut message, 2, &keys);
        encode_packed_field(&mut message, 3, &values);
        encode_info_field(&mut message, way.id, &way.meta, way.deleted, &mut table);
        let mut delta = Vec::new();
        encode_delta_refs(&mut delta, &way.nodes);
        encode_bytes_field(&mut message, 8, &delta);
        encode_bytes_field(&mut group, 3, &message);
    }

    let mut relations: Vec<&Relation> = data
        .relations
        .values()
        .filter(|relation| !relation.deleted || relation.id > 0)
        .collect();
    relations.sort_by(|a, b| crate::model::by_id(*a, *b));
    for relation in relations {
        let mut message = Vec::new();
        encode_varint_field(&mut message, 1, relation.id as u64);
        let (keys, values) = intern_tags(&mut table, &relation.tags);
        encode_packed_field(&mut message, 2, &keys);
        encode_packed_field(&mut message, 3, &values);
        encode_info_field(
            &mut message,
            relation.id,
            &relation.meta,
            relation.deleted,
            &mut table,
        );

        let mut roles = Vec::new();
        let mut member_ids = Vec::new();
        let mut types = Vec::new();
        let mut last_id = 0i64;
        for member in &relation.members {
            encode_varint(&mut roles, u64::from(table.intern(&member.role)));
            encode_signed_delta(&mut member_ids, member.id, &mut last_id);
            types.push(match member.kind.as_str() {
                "way" => 1,
                "relation" => 2,
                _ => 0,
            });
        }
        encode_bytes_field(&mut message, 8, &roles);
        encode_bytes_field(&mut message, 9, &member_ids);
        encode_packed_field(&mut message, 10, &types);
        encode_bytes_field(&mut group, 4, &message);
    }

    // StringTable message (field 1 of PrimitiveBlock).
    let mut string_table = Vec::new();
    for value in &table.values {
        encode_bytes_field(&mut string_table, 1, value.as_bytes());
    }

    let mut block = Vec::new();
    encode_bytes_field(&mut block, 1, &string_table);
    if !group.is_empty() {
        encode_bytes_field(&mut block, 2, &group);
    }
    encode_varint_field(&mut block, 17, 100); // granularity
    block
}

fn intern_tags(table: &mut StringTable, tags: &Tags) -> (Vec<u64>, Vec<u64>) {
    let mut keys = Vec::new();
    let mut values = Vec::new();
    for (key, value) in tags.iter() {
        keys.push(u64::from(table.intern(key)));
        values.push(u64::from(table.intern(value)));
    }
    (keys, values)
}

fn coord_to_raw(value: f64) -> i64 {
    (value * 1e9 / 100.0).round() as i64
}

fn encode_delta_refs(out: &mut Vec<u8>, ids: &[i64]) {
    let mut last = 0i64;
    for id in ids {
        encode_signed_delta(out, *id, &mut last);
    }
}

fn encode_signed_delta(out: &mut Vec<u8>, value: i64, last: &mut i64) {
    encode_zigzag(out, value - *last);
    *last = value;
}

fn encode_dense_nodes(nodes: &[&Node], table: &mut StringTable, group: &mut Vec<u8>) {
    let mut ids = Vec::new();
    let mut lats = Vec::new();
    let mut lons = Vec::new();
    let mut keys_values = Vec::new();
    let mut last_id = 0i64;
    let mut last_lat = 0i64;
    let mut last_lon = 0i64;
    let mut any_tags = false;
    for node in nodes {
        encode_signed_delta(&mut ids, node.id, &mut last_id);
        encode_signed_delta(&mut lats, coord_to_raw(node.lat), &mut last_lat);
        encode_signed_delta(&mut lons, coord_to_raw(node.lon), &mut last_lon);
        for (key, value) in node.tags.iter() {
            encode_varint(&mut keys_values, u64::from(table.intern(key)));
            encode_varint(&mut keys_values, u64::from(table.intern(value)));
            any_tags = true;
        }
        // 0 terminates this node's tag list.
        keys_values.push(0);
    }
    let mut dense = Vec::new();
    encode_bytes_field(&mut dense, 1, &ids);
    encode_bytes_field(&mut dense, 8, &lats);
    encode_bytes_field(&mut dense, 9, &lons);
    if any_tags {
        encode_bytes_field(&mut dense, 10, &keys_values);
    }
    encode_bytes_field(group, 2, &dense);
}

fn has_metadata(meta: &OsmMeta, deleted: bool) -> bool {
    meta.version > 0
        || !meta.visible
        || deleted
        || meta.timestamp.is_some()
        || meta.user.is_some()
        || meta.uid.is_some()
        || meta.changeset.is_some()
}

fn encode_info_field(
    out: &mut Vec<u8>,
    id: i64,
    meta: &OsmMeta,
    deleted: bool,
    table: &mut StringTable,
) {
    if id <= 0 && !has_metadata(meta, deleted) {
        return;
    }
    let mut info = Vec::new();
    if meta.version > 0 {
        encode_varint_field(&mut info, 1, u64::from(meta.version));
    }
    if let Some(seconds) = meta.timestamp.as_deref().and_then(parse_epoch) {
        encode_varint_field(&mut info, 2, seconds as u64);
    }
    if let Some(changeset) = meta.changeset {
        encode_varint_field(&mut info, 3, changeset as u64);
    }
    if let Some(uid) = meta.uid {
        encode_varint_field(&mut info, 4, uid as u64);
    }
    if let Some(user) = &meta.user {
        encode_varint_field(&mut info, 5, u64::from(table.intern(user)));
    }
    if deleted || !meta.visible {
        encode_varint_field(&mut info, 6, 0);
    }
    encode_bytes_field(out, 4, &info);
}

// ---------------------------------------------------------------------------
// PrimitiveBlock decoding
// ---------------------------------------------------------------------------

fn parse_primitive_block(block: &[u8], data: &mut DataBuilder) -> Result<(), String> {
    let mut cursor = Cursor::new(block);
    let mut strings: Vec<String> = Vec::new();
    let mut groups: Vec<&[u8]> = Vec::new();
    let mut granularity: i64 = 100;
    let mut lat_offset: i64 = 0;
    let mut lon_offset: i64 = 0;
    while !cursor.done() {
        let (field, wire) = cursor.key()?;
        match (field, wire) {
            (1, 2) => strings = parse_string_table(cursor.bytes()?)?,
            (2, 2) => groups.push(cursor.bytes()?),
            (17, 0) => granularity = cursor.varint()? as i64,
            (19, 0) => lat_offset = cursor.varint()? as i64,
            (20, 0) => lon_offset = cursor.varint()? as i64,
            _ => cursor.skip(wire)?,
        }
    }
    for group in groups {
        parse_group(group, &strings, granularity, lat_offset, lon_offset, data)?;
    }
    Ok(())
}

fn parse_string_table(block: &[u8]) -> Result<Vec<String>, String> {
    let mut strings = Vec::new();
    let mut cursor = Cursor::new(block);
    while !cursor.done() {
        let (field, wire) = cursor.key()?;
        match (field, wire) {
            (1, 2) => strings.push(String::from_utf8_lossy(cursor.bytes()?).into_owned()),
            _ => cursor.skip(wire)?,
        }
    }
    Ok(strings)
}

fn parse_group(
    group: &[u8],
    strings: &[String],
    granularity: i64,
    lat_offset: i64,
    lon_offset: i64,
    data: &mut DataBuilder,
) -> Result<(), String> {
    let mut cursor = Cursor::new(group);
    while !cursor.done() {
        let (field, wire) = cursor.key()?;
        match (field, wire) {
            (1, 2) => parse_node(
                cursor.bytes()?,
                strings,
                granularity,
                lat_offset,
                lon_offset,
                data,
            )?,
            (2, 2) => parse_dense_nodes(
                cursor.bytes()?,
                strings,
                granularity,
                lat_offset,
                lon_offset,
                data,
            )?,
            (3, 2) => parse_way(cursor.bytes()?, strings, data)?,
            (4, 2) => parse_relation(cursor.bytes()?, strings, data)?,
            _ => cursor.skip(wire)?,
        }
    }
    Ok(())
}

fn parse_node(
    message: &[u8],
    strings: &[String],
    granularity: i64,
    lat_offset: i64,
    lon_offset: i64,
    data: &mut DataBuilder,
) -> Result<(), String> {
    let mut id = 0i64;
    let mut lat = 0i64;
    let mut lon = 0i64;
    let mut keys = Vec::new();
    let mut values = Vec::new();
    let mut meta = OsmMeta::default();
    let mut deleted = false;
    let mut cursor = Cursor::new(message);
    while !cursor.done() {
        let (field, wire) = cursor.key()?;
        match (field, wire) {
            (1, 0) => id = cursor.zigzag()?,
            (2, 2) => keys = cursor.packed_varints()?,
            (3, 2) => values = cursor.packed_varints()?,
            (4, 2) => (meta, deleted) = parse_info(cursor.bytes()?, strings)?,
            (8, 0) => lat = cursor.zigzag()?,
            (9, 0) => lon = cursor.zigzag()?,
            _ => cursor.skip(wire)?,
        }
    }
    let mut node = Node::new(
        id,
        decode_coord(lat, granularity, lat_offset),
        decode_coord(lon, granularity, lon_offset),
    );
    node.tags = tags_from(strings, &keys, &values);
    node.meta = meta;
    node.deleted = deleted;
    data.insert_node(node);
    Ok(())
}

fn parse_dense_nodes(
    message: &[u8],
    strings: &[String],
    granularity: i64,
    lat_offset: i64,
    lon_offset: i64,
    data: &mut DataBuilder,
) -> Result<(), String> {
    let mut ids = Vec::new();
    let mut lats = Vec::new();
    let mut lons = Vec::new();
    let mut keys_values = Vec::new();
    let mut info = DenseInfo::default();
    let mut cursor = Cursor::new(message);
    while !cursor.done() {
        let (field, wire) = cursor.key()?;
        match (field, wire) {
            (1, 2) => ids = cursor.packed_deltas()?,
            (5, 2) => info = parse_dense_info(cursor.bytes()?, strings)?,
            (8, 2) => lats = cursor.packed_deltas()?,
            (9, 2) => lons = cursor.packed_deltas()?,
            (10, 2) => keys_values = cursor.packed_varints()?,
            _ => cursor.skip(wire)?,
        }
    }
    if lats.len() != ids.len() || lons.len() != ids.len() {
        return Err("dense node coordinate arrays have different lengths".to_string());
    }
    let mut key_position = 0usize;
    for (index, id) in ids.iter().enumerate() {
        let mut node = Node::new(
            *id,
            decode_coord(lats[index], granularity, lat_offset),
            decode_coord(lons[index], granularity, lon_offset),
        );
        if !keys_values.is_empty() {
            let mut keys = Vec::new();
            let mut values = Vec::new();
            while key_position < keys_values.len() && keys_values[key_position] != 0 {
                keys.push(keys_values[key_position]);
                if key_position + 1 >= keys_values.len() {
                    return Err("dense node tag list is missing a value".to_string());
                }
                values.push(keys_values[key_position + 1]);
                key_position += 2;
            }
            key_position += 1;
            node.tags = tags_from(strings, &keys, &values);
        }
        node.meta = info.meta(index);
        node.deleted = !node.meta.visible;
        data.insert_node(node);
    }
    Ok(())
}

fn parse_way(message: &[u8], strings: &[String], data: &mut DataBuilder) -> Result<(), String> {
    let mut id = 0i64;
    let mut keys = Vec::new();
    let mut values = Vec::new();
    let mut refs = Vec::new();
    let mut meta = OsmMeta::default();
    let mut deleted = false;
    let mut cursor = Cursor::new(message);
    while !cursor.done() {
        let (field, wire) = cursor.key()?;
        match (field, wire) {
            (1, 0) => id = cursor.varint()? as i64,
            (2, 2) => keys = cursor.packed_varints()?,
            (3, 2) => values = cursor.packed_varints()?,
            (4, 2) => (meta, deleted) = parse_info(cursor.bytes()?, strings)?,
            (8, 2) => refs = cursor.packed_deltas()?,
            _ => cursor.skip(wire)?,
        }
    }
    let mut way = Way::new(id);
    way.nodes = refs;
    way.tags = tags_from(strings, &keys, &values);
    way.meta = meta;
    way.deleted = deleted;
    data.insert_way(way);
    Ok(())
}

fn parse_relation(message: &[u8], strings: &[String], data: &mut DataBuilder) -> Result<(), String> {
    let mut id = 0i64;
    let mut keys = Vec::new();
    let mut values = Vec::new();
    let mut roles = Vec::new();
    let mut member_ids = Vec::new();
    let mut types = Vec::new();
    let mut meta = OsmMeta::default();
    let mut deleted = false;
    let mut cursor = Cursor::new(message);
    while !cursor.done() {
        let (field, wire) = cursor.key()?;
        match (field, wire) {
            (1, 0) => id = cursor.varint()? as i64,
            (2, 2) => keys = cursor.packed_varints()?,
            (3, 2) => values = cursor.packed_varints()?,
            (4, 2) => (meta, deleted) = parse_info(cursor.bytes()?, strings)?,
            (8, 2) => roles = cursor.packed_varints()?,
            (9, 2) => member_ids = cursor.packed_deltas()?,
            (10, 2) => types = cursor.packed_varints()?,
            _ => cursor.skip(wire)?,
        }
    }
    let mut relation = Relation::new(id);
    for (index, member_id) in member_ids.iter().enumerate() {
        let role = roles
            .get(index)
            .and_then(|index| strings.get(*index as usize))
            .cloned()
            .unwrap_or_default();
        let kind = match types.get(index).copied().unwrap_or(0) {
            1 => "way",
            2 => "relation",
            _ => "node",
        };
        relation.members.push(Member {
            kind: kind.to_string(),
            id: *member_id,
            role,
        });
    }
    relation.tags = tags_from(strings, &keys, &values);
    relation.meta = meta;
    relation.deleted = deleted;
    data.insert_relation(relation);
    Ok(())
}

fn parse_info(message: &[u8], strings: &[String]) -> Result<(OsmMeta, bool), String> {
    let mut meta = OsmMeta::default();
    let mut deleted = false;
    let mut cursor = Cursor::new(message);
    while !cursor.done() {
        let (field, wire) = cursor.key()?;
        match (field, wire) {
            (1, 0) => meta.version = cursor.varint()? as u32,
            (2, 0) => {
                let seconds = cursor.varint()? as i64;
                meta.timestamp = Some(format_epoch(seconds));
            }
            (3, 0) => meta.changeset = Some(cursor.varint()? as i64),
            (4, 0) => meta.uid = Some(cursor.varint()? as i64),
            (5, 0) => {
                let index = cursor.varint()? as usize;
                if let Some(user) = strings.get(index) {
                    meta.user = Some(user.clone());
                }
            }
            (6, 0) => {
                meta.visible = cursor.varint()? != 0;
                deleted = !meta.visible;
            }
            _ => cursor.skip(wire)?,
        }
    }
    Ok((meta, deleted))
}

#[derive(Default)]
struct DenseInfo {
    versions: Vec<u32>,
    timestamps: Vec<i64>,
    changesets: Vec<i64>,
    uids: Vec<i64>,
    users: Vec<String>,
    visible: Vec<bool>,
}

impl DenseInfo {
    fn meta(&self, index: usize) -> OsmMeta {
        OsmMeta {
            version: self.versions.get(index).copied().unwrap_or(0),
            visible: self.visible.get(index).copied().unwrap_or(true),
            timestamp: self
                .timestamps
                .get(index)
                .map(|seconds| format_epoch(*seconds)),
            user: self.users.get(index).cloned(),
            uid: self.uids.get(index).copied(),
            changeset: self.changesets.get(index).copied(),
        }
    }
}

fn parse_dense_info(message: &[u8], strings: &[String]) -> Result<DenseInfo, String> {
    let mut info = DenseInfo::default();
    let mut cursor = Cursor::new(message);
    while !cursor.done() {
        let (field, wire) = cursor.key()?;
        match (field, wire) {
            (1, 2) => {
                info.versions = cursor
                    .packed_varints()?
                    .into_iter()
                    .map(|value| value as u32)
                    .collect();
            }
            (2, 2) => info.timestamps = cursor.packed_deltas()?,
            (3, 2) => info.changesets = cursor.packed_deltas()?,
            (4, 2) => info.uids = cursor.packed_deltas()?,
            (5, 2) => {
                let indexes = cursor.packed_deltas()?;
                info.users = indexes
                    .into_iter()
                    .map(|index| strings.get(index as usize).cloned().unwrap_or_default())
                    .collect();
            }
            (6, 2) => {
                info.visible = cursor
                    .packed_varints()?
                    .into_iter()
                    .map(|value| value != 0)
                    .collect();
            }
            _ => cursor.skip(wire)?,
        }
    }
    Ok(info)
}

/// Formats Unix seconds as an OSM XML timestamp. Uses the civil-from-days algorithm so the
/// core needs no date crate.
fn format_epoch(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let remainder = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        remainder / 3600,
        (remainder % 3600) / 60,
        remainder % 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    (year, month as u32, day as u32)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = i64::from(if month > 2 { month - 3 } else { month + 9 });
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parses an OSM XML timestamp (`YYYY-MM-DDThh:mm:ssZ`) back to Unix seconds.
fn parse_epoch(text: &str) -> Option<i64> {
    if !text.is_ascii() || text.len() < 10 {
        return None;
    }
    let bytes = text.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year: i64 = text[0..4].parse().ok()?;
    let month: u32 = text[5..7].parse().ok()?;
    let day: u32 = text[8..10].parse().ok()?;
    let mut seconds = days_from_civil(year, month, day) * 86_400;
    if bytes.len() >= 19 && bytes[10] == b'T' && bytes[13] == b':' && bytes[16] == b':' {
        let hour: i64 = text[11..13].parse().ok()?;
        let minute: i64 = text[14..16].parse().ok()?;
        let second: i64 = text[17..19].parse().ok()?;
        seconds += hour * 3600 + minute * 60 + second;
    }
    Some(seconds)
}

fn tags_from(strings: &[String], keys: &[u64], values: &[u64]) -> Tags {
    let mut tags = Tags::new();
    for index in 0..keys.len().min(values.len()) {
        let key = strings
            .get(keys[index] as usize)
            .map(String::as_str)
            .unwrap_or("");
        let value = strings
            .get(values[index] as usize)
            .map(String::as_str)
            .unwrap_or("");
        if !key.is_empty() {
            tags.put(key, value);
        }
    }
    tags
}

fn decode_coord(raw: i64, granularity: i64, offset: i64) -> f64 {
    let value = i128::from(offset) + i128::from(granularity) * i128::from(raw);
    value as f64 / 1e9
}

// ---------------------------------------------------------------------------
// Protobuf primitives
// ---------------------------------------------------------------------------

fn encode_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn encode_zigzag(out: &mut Vec<u8>, value: i64) {
    encode_varint(out, ((value << 1) ^ (value >> 63)) as u64);
}

fn encode_varint_field(out: &mut Vec<u8>, field: u32, value: u64) {
    encode_varint(out, u64::from(field << 3));
    encode_varint(out, value);
}

fn encode_zigzag_field(out: &mut Vec<u8>, field: u32, value: i64) {
    encode_varint(out, u64::from(field << 3));
    encode_zigzag(out, value);
}

fn encode_bytes_field(out: &mut Vec<u8>, field: u32, value: &[u8]) {
    encode_varint(out, u64::from((field << 3) | 2));
    encode_varint(out, value.len() as u64);
    out.extend_from_slice(value);
}

fn encode_packed_field(out: &mut Vec<u8>, field: u32, values: &[u64]) {
    let mut payload = Vec::new();
    for value in values {
        encode_varint(&mut payload, *value);
    }
    encode_bytes_field(out, field, &payload);
}

struct Cursor<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }

    fn done(&self) -> bool {
        self.position >= self.data.len()
    }

    fn varint(&mut self) -> Result<u64, String> {
        let mut value = 0u64;
        let mut shift = 0u32;
        loop {
            let Some(byte) = self.data.get(self.position).copied() else {
                return Err("truncated protobuf varint".to_string());
            };
            self.position += 1;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
            shift += 7;
            if shift >= 64 {
                return Err("protobuf varint too long".to_string());
            }
        }
    }

    fn zigzag(&mut self) -> Result<i64, String> {
        let value = self.varint()?;
        Ok(((value >> 1) as i64) ^ -((value & 1) as i64))
    }

    fn key(&mut self) -> Result<(u32, u32), String> {
        let key = self.varint()?;
        Ok(((key >> 3) as u32, (key & 7) as u32))
    }

    fn bytes(&mut self) -> Result<&'a [u8], String> {
        let length = self.varint()? as usize;
        // Compare against the remaining bytes, not `position + length`: a corrupt varint
        // can be `u64::MAX`, and the addition would overflow before the bounds check.
        if length > self.data.len() - self.position {
            return Err("truncated protobuf field".to_string());
        }
        let bytes = &self.data[self.position..self.position + length];
        self.position += length;
        Ok(bytes)
    }

    fn packed_varints(&mut self) -> Result<Vec<u64>, String> {
        let bytes = self.bytes()?;
        let mut cursor = Cursor::new(bytes);
        let mut values = Vec::new();
        while !cursor.done() {
            values.push(cursor.varint()?);
        }
        Ok(values)
    }

    fn packed_deltas(&mut self) -> Result<Vec<i64>, String> {
        let bytes = self.bytes()?;
        let mut cursor = Cursor::new(bytes);
        let mut values = Vec::new();
        let mut last = 0i64;
        while !cursor.done() {
            last += cursor.zigzag()?;
            values.push(last);
        }
        Ok(values)
    }

    fn skip(&mut self, wire: u32) -> Result<(), String> {
        match wire {
            0 => {
                self.varint()?;
            }
            1 => {
                if self.position + 8 > self.data.len() {
                    return Err("truncated 64-bit field".to_string());
                }
                self.position += 8;
            }
            2 => {
                self.bytes()?;
            }
            5 => {
                if self.position + 4 > self.data.len() {
                    return Err("truncated 32-bit field".to_string());
                }
                self.position += 4;
            }
            other => return Err(format!("unsupported protobuf wire type {other}")),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dump::dump_data;

    fn sample() -> DataSet {
        let mut data = DataSet::default();
        let mut a = Node::new(1, 10.1234567, 20.7654321);
        a.tags.put("name", "A&B");
        a.meta.version = 3;
        data.insert_node(a);
        data.insert_node(Node::new(2, -45.5, 170.25));
        let mut way = Way::new(10);
        way.nodes = vec![1, 2];
        way.tags.put("highway", "path");
        way.meta.version = 2;
        data.insert_way(way);
        let mut relation = Relation::new(20);
        relation.tags.put("type", "route");
        relation.members.push(Member {
            kind: "way".to_string(),
            id: 10,
            role: "forward".to_string(),
        });
        data.insert_relation(relation);
        data
    }

    #[test]
    fn pbf_round_trips_dataset() {
        let data = sample();
        let bytes = write_bytes(&data);
        let reparsed = read_bytes(&bytes).unwrap();
        assert_eq!(dump_data(&data), dump_data(&reparsed));
    }

    #[test]
    fn pbf_round_trips_header_bounds() {
        let mut data = sample();
        data.bounds = Some(crate::model::Bounds {
            min_lat: 47.04774,
            min_lon: 9.471078,
            max_lat: 47.27128,
            max_lon: 9.636217,
        });
        let reparsed = read_bytes(&write_bytes(&data)).unwrap();
        let bounds = reparsed.bounds.expect("bounds survive a write/read");
        let expected = data.bounds.unwrap();
        assert!((bounds.min_lat - expected.min_lat).abs() < 1e-9);
        assert!((bounds.min_lon - expected.min_lon).abs() < 1e-9);
        assert!((bounds.max_lat - expected.max_lat).abs() < 1e-9);
        assert!((bounds.max_lon - expected.max_lon).abs() < 1e-9);
    }

    #[test]
    fn reads_header_bbox() {
        // Hand-built header with a HeaderBBox in nanodegrees.
        let mut bbox = Vec::new();
        encode_zigzag_field(&mut bbox, 1, 9_471_078_000);
        encode_zigzag_field(&mut bbox, 2, 9_636_217_000);
        encode_zigzag_field(&mut bbox, 3, 47_271_280_000);
        encode_zigzag_field(&mut bbox, 4, 47_047_740_000);
        let mut header = Vec::new();
        encode_bytes_field(&mut header, 1, &bbox);
        encode_bytes_field(&mut header, 4, b"OsmSchema-V0.6");
        encode_bytes_field(&mut header, 4, b"DenseNodes");
        let mut file = Vec::new();
        write_blob(&mut file, "OSMHeader", &header);
        let data = read_bytes(&file).unwrap();
        let bounds = data.bounds.expect("header bbox must become data bounds");
        assert!((bounds.min_lon - 9.471078).abs() < 1e-9);
        assert!((bounds.max_lon - 9.636217).abs() < 1e-9);
        assert!((bounds.min_lat - 47.047740).abs() < 1e-9);
        assert!((bounds.max_lat - 47.271280).abs() < 1e-9);
    }

    #[test]
    fn pbf_round_trips_metadata() {
        let mut data = sample();
        {
            let node = data.node_mut(1).unwrap();
            node.meta.timestamp = Some("2020-02-03T04:05:06Z".to_string());
            node.meta.user = Some("alice".to_string());
            node.meta.uid = Some(42);
            node.meta.changeset = Some(1234);
            node.meta.visible = true;
        }
        {
            let way = data.way_mut(10).unwrap();
            way.meta.timestamp = Some("2021-12-31T23:59:59Z".to_string());
            way.meta.user = Some("bob".to_string());
            way.meta.uid = Some(7);
            way.meta.changeset = Some(99);
        }
        let bytes = write_bytes(&data);
        let reparsed = read_bytes(&bytes).unwrap();
        assert_eq!(reparsed.node(1).unwrap().meta, data.node(1).unwrap().meta);
        assert_eq!(reparsed.way(10).unwrap().meta, data.way(10).unwrap().meta);
        assert_eq!(
            reparsed.relation(20).unwrap().meta,
            data.relation(20).unwrap().meta
        );
    }

    /// Returns the PrimitiveGroup bytes of the single OSMData blob.
    fn primitive_group(data: &DataSet) -> Vec<u8> {
        let bytes = write_bytes(data);
        let mut position = 0usize;
        while position < bytes.len() {
            let header_length =
                u32::from_be_bytes(bytes[position..position + 4].try_into().unwrap()) as usize;
            position += 4;
            let header = &bytes[position..position + header_length];
            position += header_length;
            let mut cursor = Cursor::new(header);
            let mut kind = String::new();
            let mut data_size = 0usize;
            while !cursor.done() {
                let (field, wire) = cursor.key().unwrap();
                match (field, wire) {
                    (1, 2) => kind = String::from_utf8_lossy(cursor.bytes().unwrap()).into_owned(),
                    (3, 0) => data_size = cursor.varint().unwrap() as usize,
                    _ => cursor.skip(wire).unwrap(),
                }
            }
            let blob = &bytes[position..position + data_size];
            position += data_size;
            if kind == "OSMData" {
                let block = decode_blob(blob).unwrap();
                let mut cursor = Cursor::new(&block);
                while !cursor.done() {
                    let (field, wire) = cursor.key().unwrap();
                    if field == 2 && wire == 2 {
                        return cursor.bytes().unwrap().to_vec();
                    }
                    cursor.skip(wire).unwrap();
                }
            }
        }
        panic!("no OSMData primitive group");
    }

    fn group_fields(group: &[u8]) -> Vec<u32> {
        let mut cursor = Cursor::new(group);
        let mut fields = Vec::new();
        while !cursor.done() {
            let (field, wire) = cursor.key().unwrap();
            fields.push(field);
            cursor.skip(wire).unwrap();
        }
        fields
    }

    #[test]
    fn writes_plain_nodes_as_dense_nodes() {
        let mut data = DataSet::default();
        let mut first = Node::new(1, 1.0, 2.0);
        first.tags.put("amenity", "bench");
        data.insert_node(first);
        data.insert_node(Node::new(2, 3.0, 4.0));
        let group = primitive_group(&data);
        assert_eq!(group_fields(&group), vec![2]);
        let reparsed = read_bytes(&write_bytes(&data)).unwrap();
        assert_eq!(dump_data(&data), dump_data(&reparsed));
    }

    #[test]
    fn reads_dense_nodes() {
        // Hand-built PrimitiveBlock with a dense group: ids 1,2; lat/lon deltas; no tags.
        let mut strings = Vec::new();
        encode_bytes_field(&mut strings, 1, b"");
        let mut dense = Vec::new();
        let mut ids = Vec::new();
        let mut last_id = 0;
        encode_signed_delta(&mut ids, 1, &mut last_id);
        encode_signed_delta(&mut ids, 2, &mut last_id);
        encode_bytes_field(&mut dense, 1, &ids);
        let mut lats = Vec::new();
        let mut last_lat = 0;
        encode_signed_delta(&mut lats, 100_000_000, &mut last_lat);
        encode_signed_delta(&mut lats, 101_000_000, &mut last_lat);
        encode_bytes_field(&mut dense, 8, &lats);
        let mut lons = Vec::new();
        let mut last_lon = 0;
        encode_signed_delta(&mut lons, 200_000_000, &mut last_lon);
        encode_signed_delta(&mut lons, 201_000_000, &mut last_lon);
        encode_bytes_field(&mut dense, 9, &lons);
        let mut group = Vec::new();
        encode_bytes_field(&mut group, 2, &dense);
        let mut block = Vec::new();
        encode_bytes_field(&mut block, 1, &strings);
        encode_bytes_field(&mut block, 2, &group);
        encode_varint_field(&mut block, 17, 100);

        let mut file = Vec::new();
        write_blob(&mut file, "OSMHeader", b"");
        write_blob(&mut file, "OSMData", &block);
        let data = read_bytes(&file).unwrap();
        assert_eq!(data.nodes.len(), 2);
        assert!((data.node(1).unwrap().lat - 10.0).abs() < 1e-9);
        assert!((data.node(2).unwrap().lon - 20.1).abs() < 1e-9);
    }

    #[test]
    fn a_blob_data_length_that_overflows_is_an_error_not_a_panic() {
        // A header that claims a `u64::MAX` data size: `position + data_size` would wrap.
        let mut header = Vec::new();
        encode_bytes_field(&mut header, 1, b"OSMData");
        encode_varint_field(&mut header, 3, u64::MAX);
        let mut file = Vec::new();
        file.extend_from_slice(&(header.len() as u32).to_be_bytes());
        file.extend_from_slice(&header);

        let error = read_bytes(&file).unwrap_err();
        assert!(error.contains("truncated PBF blob"), "{error}");
    }

    #[test]
    fn a_field_length_that_overflows_is_an_error_not_a_panic() {
        // A length-delimited field whose length varint is `u64::MAX`.
        let mut data = vec![0xFF; 9];
        data.push(0x01);
        let mut cursor = Cursor::new(&data);
        let error = cursor.bytes().unwrap_err();
        assert!(error.contains("truncated protobuf field"), "{error}");
    }
}
