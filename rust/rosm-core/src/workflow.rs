//! Edit workflow scripts.
//!
//! A script is a line-oriented list of edit commands, the same commands the Java oracle
//! harness runs through JOSM's classes. Symbols name newly created primitives so later lines
//! can refer to them; fixture primitives are addressed as `n<id>`, `w<id>`, `r<id>`.
//!
//! ```text
//! add_node a 10.0 20.0
//! tag_set a amenity bench
//! draw_way w1000 n1 a
//! split_way w200 n5 wnew
//! ```
//!
//! The runner reports results or an error with the script line number.

use std::collections::HashMap;
use std::path::Path;

use crate::editor::{EditError, Editor, Primitive};
use crate::model::{Member, Tags};
use crate::xml;

#[derive(Debug)]
pub struct WorkflowError {
    pub line: usize,
    pub message: String,
}

impl std::fmt::Display for WorkflowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for WorkflowError {}

fn line_error(line: usize, message: impl Into<String>) -> WorkflowError {
    WorkflowError {
        line,
        message: message.into(),
    }
}

struct Runner {
    editor: Editor,
    symbols: HashMap<String, Primitive>,
}

impl Runner {
    fn new(data: crate::model::DataSet) -> Self {
        let mut symbols = HashMap::new();
        for id in data.node_ids() {
            symbols.insert(format!("n{id}"), Primitive::Node(id));
        }
        for id in data.way_ids() {
            symbols.insert(format!("w{id}"), Primitive::Way(id));
        }
        for id in data.relation_ids() {
            symbols.insert(format!("r{id}"), Primitive::Relation(id));
        }
        Self {
            editor: Editor::from_data(data),
            symbols,
        }
    }

    fn primitive(&self, line: usize, symbol: &str) -> Result<Primitive, WorkflowError> {
        self.symbols
            .get(symbol)
            .copied()
            .ok_or_else(|| line_error(line, format!("unknown symbol '{symbol}'")))
    }

    fn node(&self, line: usize, symbol: &str) -> Result<i64, WorkflowError> {
        match self.primitive(line, symbol)? {
            Primitive::Node(id) => Ok(id),
            other => Err(line_error(
                line,
                format!("'{symbol}' is not a node (id {})", other.id()),
            )),
        }
    }

    fn way(&self, line: usize, symbol: &str) -> Result<i64, WorkflowError> {
        match self.primitive(line, symbol)? {
            Primitive::Way(id) => Ok(id),
            other => Err(line_error(
                line,
                format!("'{symbol}' is not a way (id {})", other.id()),
            )),
        }
    }

    fn relation(&self, line: usize, symbol: &str) -> Result<i64, WorkflowError> {
        match self.primitive(line, symbol)? {
            Primitive::Relation(id) => Ok(id),
            other => Err(line_error(
                line,
                format!("'{symbol}' is not a relation (id {})", other.id()),
            )),
        }
    }

    fn member(&self, line: usize, symbol: &str, role: &str) -> Result<Member, WorkflowError> {
        let primitive = self.primitive(line, symbol)?;
        let kind = match primitive {
            Primitive::Node(_) => "node",
            Primitive::Way(_) => "way",
            Primitive::Relation(_) => "relation",
        };
        Ok(Member {
            kind: kind.to_owned(),
            id: primitive.id(),
            role: role.to_owned(),
        })
    }

    fn edit(&mut self, line: usize, result: Result<(), EditError>) -> Result<(), WorkflowError> {
        result.map_err(|error| line_error(line, error.to_string()))
    }

    fn run(&mut self, line: usize, tokens: &[&str]) -> Result<(), WorkflowError> {
        let command = tokens[0];
        let need = |count: usize| -> Result<(), WorkflowError> {
            if tokens.len() < count {
                Err(line_error(
                    line,
                    format!("'{command}' needs at least {} arguments", count - 1),
                ))
            } else {
                Ok(())
            }
        };
        match command {
            "add_node" => {
                need(4).map_err(|_| line_error(line, "usage: add_node <symbol> <lat> <lon>"))?;
                let lat = parse_f64(line, tokens[2])?;
                let lon = parse_f64(line, tokens[3])?;
                let id = self
                    .editor
                    .add_node(lat, lon)
                    .map_err(|error| line_error(line, error.to_string()))?;
                self.symbols
                    .insert(tokens[1].to_string(), Primitive::Node(id));
            }
            "move_node" => {
                need(4).map_err(|_| line_error(line, "usage: move_node <node> <lat> <lon>"))?;
                let id = self.node(line, tokens[1])?;
                let lat = parse_f64(line, tokens[2])?;
                let lon = parse_f64(line, tokens[3])?;
                let result = self.editor.move_node(id, lat, lon);
                self.edit(line, result)?;
            }
            "tag_set" => {
                need(4)
                    .map_err(|_| line_error(line, "usage: tag_set <primitive> <key> <value>"))?;
                let primitive = self.primitive(line, tokens[1])?;
                let result = self.editor.set_tag(primitive, tokens[2], Some(tokens[3]));
                self.edit(line, result)?;
            }
            "tag_remove" => {
                need(3).map_err(|_| line_error(line, "usage: tag_remove <primitive> <key>"))?;
                let primitive = self.primitive(line, tokens[1])?;
                let result = self.editor.set_tag(primitive, tokens[2], None);
                self.edit(line, result)?;
            }
            "draw_way" => {
                need(3).map_err(|_| line_error(line, "usage: draw_way <symbol> <node>..."))?;
                let mut nodes = Vec::new();
                for symbol in &tokens[2..] {
                    nodes.push(self.node(line, symbol)?);
                }
                let id = self
                    .editor
                    .add_way(&nodes)
                    .map_err(|error| line_error(line, error.to_string()))?;
                self.symbols
                    .insert(tokens[1].to_string(), Primitive::Way(id));
            }
            "add_relation" => {
                need(2).map_err(|_| line_error(line, "usage: add_relation <symbol>"))?;
                let id = self
                    .editor
                    .add_relation(&[], &Tags::new())
                    .map_err(|error| line_error(line, error.to_string()))?;
                self.symbols
                    .insert(tokens[1].to_string(), Primitive::Relation(id));
            }
            "extend_way" => {
                need(3).map_err(|_| line_error(line, "usage: extend_way <way> <node> [start]"))?;
                let way = self.way(line, tokens[1])?;
                let node = self.node(line, tokens[2])?;
                let at_start = tokens.get(3) == Some(&"start");
                let result = self.editor.extend_way(way, node, at_start);
                self.edit(line, result)?;
            }
            "split_way" => {
                need(4).map_err(|_| {
                    line_error(line, "usage: split_way <way> <at-node> <new-way-symbol>")
                })?;
                let way = self.way(line, tokens[1])?;
                let at = self.node(line, tokens[2])?;
                let new_ways = self
                    .editor
                    .split_way(way, &[at])
                    .map_err(|error| line_error(line, error.to_string()))?;
                let Some(first) = new_ways.first() else {
                    return Err(line_error(line, "split produced no new way"));
                };
                self.symbols
                    .insert(tokens[3].to_string(), Primitive::Way(*first));
            }
            "combine_ways" => {
                need(3).map_err(|_| line_error(line, "usage: combine_ways <way> <way>..."))?;
                let mut ways = Vec::new();
                for symbol in &tokens[1..] {
                    ways.push(self.way(line, symbol)?);
                }
                let result = self.editor.combine_ways(&ways).map(|_| ());
                self.edit(line, result)?;
            }
            "reverse_way" => {
                need(2).map_err(|_| line_error(line, "usage: reverse_way <way>"))?;
                let way = self.way(line, tokens[1])?;
                let result = self.editor.reverse_way(way);
                self.edit(line, result)?;
            }
            "merge_nodes" => {
                need(3).map_err(|_| line_error(line, "usage: merge_nodes <target> <source>..."))?;
                let target = self.node(line, tokens[1])?;
                let mut sources = Vec::new();
                for symbol in &tokens[2..] {
                    sources.push(self.node(line, symbol)?);
                }
                let result = self.editor.merge_nodes(target, &sources);
                self.edit(line, result)?;
            }
            "join_areas" => {
                need(2).map_err(|_| line_error(line, "usage: join_areas <way> <way>..."))?;
                let mut ways = Vec::new();
                for symbol in &tokens[1..] {
                    ways.push(self.way(line, symbol)?);
                }
                let result = self.editor.join_areas(&ways, &[]).map(|_| ());
                self.edit(line, result)?;
            }
            "relation_add" | "relation_add_at" => {
                let at = if command == "relation_add" {
                    need(4).map_err(|_| {
                        line_error(line, "usage: relation_add <relation> <member> <role>")
                    })?;
                    None
                } else {
                    need(5).map_err(|_| {
                        line_error(
                            line,
                            "usage: relation_add_at <relation> <index> <member> <role>",
                        )
                    })?;
                    Some(tokens[2].parse::<usize>().map_err(|_| {
                        line_error(line, format!("invalid index '{}'", tokens[2]))
                    })?)
                };
                let (relation_token, member_token, role_token) = if let Some(_) = at {
                    (tokens[1], tokens[3], tokens[4])
                } else {
                    (tokens[1], tokens[2], tokens[3])
                };
                let relation = self.relation(line, relation_token)?;
                let member = self.member(line, member_token, role_token)?;
                let result = self.editor.add_relation_members(relation, &[member], at);
                self.edit(line, result)?;
            }
            "relation_remove" => {
                need(3).map_err(|_| line_error(line, "usage: relation_remove <relation> <index>..."))?;
                let relation = self.relation(line, tokens[1])?;
                let mut indexes = Vec::new();
                for token in &tokens[2..] {
                    indexes.push(token.parse::<usize>().map_err(|_| {
                        line_error(line, format!("invalid index '{token}'"))
                    })?);
                }
                let result = self.editor.remove_relation_members(relation, &indexes);
                self.edit(line, result)?;
            }
            "relation_move" => {
                need(4).map_err(|_| {
                    line_error(line, "usage: relation_move <relation> <from> <to>")
                })?;
                let relation = self.relation(line, tokens[1])?;
                let from = tokens[2]
                    .parse::<usize>()
                    .map_err(|_| line_error(line, format!("invalid index '{}'", tokens[2])))?;
                let to = tokens[3]
                    .parse::<usize>()
                    .map_err(|_| line_error(line, format!("invalid index '{}'", tokens[3])))?;
                let result = self.editor.move_relation_member(relation, from, to);
                self.edit(line, result)?;
            }
            "relation_role" => {
                need(4).map_err(|_| {
                    line_error(line, "usage: relation_role <relation> <index> <role>")
                })?;
                let relation = self.relation(line, tokens[1])?;
                let index = tokens[2]
                    .parse::<usize>()
                    .map_err(|_| line_error(line, format!("invalid index '{}'", tokens[2])))?;
                let result = self.editor.set_relation_member_role(relation, index, tokens[3]);
                self.edit(line, result)?;
            }
            "relation_type" => {
                need(4).map_err(|_| {
                    line_error(line, "usage: relation_type <relation> <index> <kind>")
                })?;
                let relation = self.relation(line, tokens[1])?;
                let index = tokens[2]
                    .parse::<usize>()
                    .map_err(|_| line_error(line, format!("invalid index '{}'", tokens[2])))?;
                let result = self
                    .editor
                    .set_relation_member_type(relation, index, tokens[3]);
                self.edit(line, result)?;
            }
            "relation_sort" => {
                need(3).map_err(|_| {
                    line_error(line, "usage: relation_sort <relation> <index>...")
                })?;
                let relation = self.relation(line, tokens[1])?;
                let mut order = Vec::new();
                for token in &tokens[2..] {
                    order.push(token.parse::<usize>().map_err(|_| {
                        line_error(line, format!("invalid index '{token}'"))
                    })?);
                }
                let result = self.editor.reorder_relation_members(relation, &order);
                self.edit(line, result)?;
            }
            "purge" => {
                let result = self.editor.purge();
                self.edit(line, result.map(|_| ()))?;
            }
            "detach" => {
                need(2).map_err(|_| line_error(line, "usage: detach <primitive>..."))?;
                let mut selection = Vec::new();
                for token in &tokens[1..] {
                    selection.push(self.primitive(line, token)?);
                }
                let result = self.editor.detach_from_relations(&selection);
                self.edit(line, result.map(|_| ()))?;
            }
            "delete_refs" => {
                need(2).map_err(|_| line_error(line, "usage: delete_refs <primitive>..."))?;
                let mut selection = Vec::new();
                for token in &tokens[1..] {
                    selection.push(self.primitive(line, token)?);
                }
                let result = self.editor.delete_with_references(&selection);
                self.edit(line, result.map(|_| ()))?;
            }
            "delete_detaching" => {
                need(2).map_err(|_| line_error(line, "usage: delete_detaching <primitive>..."))?;
                let mut selection = Vec::new();
                for token in &tokens[1..] {
                    selection.push(self.primitive(line, token)?);
                }
                let result = self.editor.delete_detaching(&selection, true);
                self.edit(line, result.map(|_| ()))?;
            }
            "create_multipolygon" => {
                need(2).map_err(|_| {
                    line_error(line, "usage: create_multipolygon <way>...")
                })?;
                let mut ways = Vec::new();
                for token in &tokens[1..] {
                    ways.push(self.way(line, token)?);
                }
                let result = self.editor.create_multipolygon(&ways);
                self.edit(line, result.map(|_| ()))?;
            }
            "update_multipolygon" => {
                need(2).map_err(|_| {
                    line_error(line, "usage: update_multipolygon <relation> [way...]")
                })?;
                let relation = self.relation(line, tokens[1])?;
                let mut ways = Vec::new();
                for token in &tokens[2..] {
                    ways.push(self.way(line, token)?);
                }
                let result = self.editor.update_multipolygon(relation, &ways);
                self.edit(line, result.map(|_| ()))?;
            }
            "align_line" => {
                need(4).map_err(|_| {
                    line_error(line, "usage: align_line <node> <node> <node>...")
                })?;
                let mut nodes = Vec::new();
                for token in &tokens[1..] {
                    nodes.push(self.node(line, token)?);
                }
                let result = self.editor.align_in_line(&nodes);
                self.edit(line, result.map(|_| ()))?;
            }
            "align_circle" => {
                need(4).map_err(|_| {
                    line_error(line, "usage: align_circle <node> <node> <node>...")
                })?;
                let mut nodes = Vec::new();
                for token in &tokens[1..] {
                    nodes.push(self.node(line, token)?);
                }
                let result = self.editor.align_in_circle(&nodes);
                self.edit(line, result.map(|_| ()))?;
            }
            "create_circle" => {
                need(3).map_err(|_| line_error(line, "usage: create_circle <node>..."))?;
                let mut nodes = Vec::new();
                for token in &tokens[1..] {
                    nodes.push(self.node(line, token)?);
                }
                let result = self.editor.create_circle(&nodes, None);
                self.edit(line, result.map(|_| ()))?;
            }
            "orthogonalize" => {
                need(2).map_err(|_| {
                    line_error(line, "usage: orthogonalize <way-or-node>...")
                })?;
                let mut ways = Vec::new();
                let mut nodes = Vec::new();
                for token in &tokens[1..] {
                    match self.primitive(line, token)? {
                        Primitive::Node(id) => nodes.push(id),
                        Primitive::Way(id) => ways.push(id),
                        Primitive::Relation(_) => {
                            return Err(line_error(
                                line,
                                "Selection must consist only of ways and nodes.",
                            ));
                        }
                    }
                }
                let result = self.editor.orthogonalize(&ways, &nodes);
                self.edit(line, result.map(|_| ()))?;
            }
            "distribute_nodes" => {
                need(4).map_err(|_| {
                    line_error(line, "usage: distribute_nodes <node> <node> <node>...")
                })?;
                let mut nodes = Vec::new();
                for token in &tokens[1..] {
                    nodes.push(self.node(line, token)?);
                }
                let result = self.editor.distribute_nodes(&nodes);
                self.edit(line, result.map(|_| ()))?;
            }
            "distribute_way" => {
                need(2).map_err(|_| {
                    line_error(line, "usage: distribute_way <way> [node...]")
                })?;
                let way = self.way(line, tokens[1])?;
                let mut keep = Vec::new();
                for token in &tokens[2..] {
                    keep.push(self.node(line, token)?);
                }
                let result = self.editor.distribute_along_way(way, &keep);
                self.edit(line, result.map(|_| ()))?;
            }
            "join_node_way" | "join_node_way_move" => {
                let needed = if command == "join_node_way" { 4 } else { 6 };
                need(needed).map_err(|_| {
                    line_error(
                        line,
                        "usage: join_node_way[_move] <node> <way> <index> [lat lon]",
                    )
                })?;
                let node = self.node(line, tokens[1])?;
                let way = self.way(line, tokens[2])?;
                let index = tokens[3]
                    .parse::<usize>()
                    .map_err(|_| line_error(line, format!("invalid index '{}'", tokens[3])))?;
                let position = if command == "join_node_way_move" {
                    Some((parse_f64(line, tokens[4])?, parse_f64(line, tokens[5])?))
                } else {
                    None
                };
                let result = self.editor.join_node_to_way(node, way, index, position);
                self.edit(line, result)?;
            }
            "unglue" | "unglue_way" => {
                let needed = if command == "unglue" { 2 } else { 3 };
                need(needed)
                    .map_err(|_| line_error(line, "usage: unglue[_way] <node> [way]"))?;
                let node = self.node(line, tokens[1])?;
                let way = if command == "unglue_way" {
                    Some(self.way(line, tokens[2])?)
                } else {
                    None
                };
                let result = self.editor.unglue_node(node, way);
                self.edit(line, result.map(|_| ()))?;
            }
            "simplify" => {
                need(3).map_err(|_| line_error(line, "usage: simplify <way> <threshold>"))?;
                let way = self.way(line, tokens[1])?;
                let threshold = parse_f64(line, tokens[2])?;
                let result = self.editor.simplify_way(way, threshold);
                self.edit(line, result.map(|_| ()))?;
            }
            "split_segment" => {
                need(6).map_err(|_| {
                    line_error(
                        line,
                        "usage: split_segment <way> <index> <lat> <lon> <new-way-symbol>",
                    )
                })?;
                let way = self.way(line, tokens[1])?;
                let index = tokens[2]
                    .parse::<usize>()
                    .map_err(|_| line_error(line, format!("invalid index '{}'", tokens[2])))?;
                let lat = parse_f64(line, tokens[3])?;
                let lon = parse_f64(line, tokens[4])?;
                let new_ways = self
                    .editor
                    .split_way_at_segment(way, index, lat, lon)
                    .map_err(|error| line_error(line, error.to_string()))?;
                let Some(first) = new_ways.first() else {
                    return Err(line_error(line, "split produced no new way"));
                };
                self.symbols
                    .insert(tokens[5].to_string(), Primitive::Way(*first));
            }
            "delete_segment" => {
                need(3).map_err(|_| {
                    line_error(line, "usage: delete_segment <way> <index> [new-way-symbol]")
                })?;
                let way = self.way(line, tokens[1])?;
                let index = tokens[2]
                    .parse::<usize>()
                    .map_err(|_| line_error(line, format!("invalid index '{}'", tokens[2])))?;
                let new_ways = self
                    .editor
                    .delete_way_segment(way, index)
                    .map_err(|error| line_error(line, error.to_string()))?;
                if let Some(symbol) = tokens.get(3)
                    && let Some(first) = new_ways.first()
                {
                    self.symbols.insert(symbol.to_string(), Primitive::Way(*first));
                }
            }
            "close_way" => {
                need(2).map_err(|_| line_error(line, "usage: close_way <way>"))?;
                let way = self.way(line, tokens[1])?;
                let result = self.editor.close_way(way);
                self.edit(line, result)?;
            }
            "mirror" => {
                need(2).map_err(|_| line_error(line, "usage: mirror <primitive>..."))?;
                let mut nodes = Vec::new();
                for token in &tokens[1..] {
                    match self.primitive(line, token)? {
                        Primitive::Node(id) => nodes.push(id),
                        Primitive::Way(id) => {
                            let Some(way) = self.editor.data.way(id) else {
                                return Err(line_error(line, format!("way {id} does not exist")));
                            };
                            nodes.extend(way.nodes.iter().copied());
                        }
                        Primitive::Relation(_) => {}
                    }
                }
                let result = self.editor.mirror_nodes(&nodes);
                self.edit(line, result.map(|_| ()))?;
            }
            "delete" => {
                need(2).map_err(|_| line_error(line, "usage: delete <primitive>"))?;
                let primitive = self.primitive(line, tokens[1])?;
                let result = self.editor.delete(primitive);
                self.edit(line, result)?;
            }
            "undo" => {
                if !self.editor.undo() {
                    return Err(line_error(line, "nothing to undo"));
                }
            }
            "redo" => {
                if !self.editor.redo() {
                    return Err(line_error(line, "nothing to redo"));
                }
            }
            "save" => {
                need(2).map_err(|_| line_error(line, "usage: save <path>"))?;
                xml::write_file(Path::new(tokens[1]), &self.editor.data)
                    .map_err(|error| line_error(line, error.to_string()))?;
            }
            other => {
                return Err(line_error(line, format!("unknown command '{other}'")));
            }
        }
        Ok(())
    }
}

fn parse_f64(line: usize, token: &str) -> Result<f64, WorkflowError> {
    token
        .parse()
        .map_err(|_| line_error(line, format!("invalid number '{token}'")))
}

/// Runs a workflow script over `data` and returns the editor with undo history.
pub fn run_script(data: crate::model::DataSet, script: &str) -> Result<Editor, WorkflowError> {
    let mut runner = Runner::new(data);
    for (index, raw) in script.lines().enumerate() {
        let text = raw.split('#').next().unwrap_or("").trim();
        if text.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = text.split_whitespace().collect();
        runner.run(index + 1, &tokens)?;
    }
    Ok(runner.editor)
}

/// Runs a workflow script file over an OSM file (any supported compression,
/// OSM XML or PBF by content).
pub fn run_file(input: &Path, script: &Path) -> Result<Editor, Box<dyn std::error::Error>> {
    let data = crate::formats::read_osm_file(input)?;
    let text = std::fs::read_to_string(script)?;
    Ok(run_script(data, &text)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dump::dump;
    use crate::model::{DataSet, Node};

    fn sample() -> DataSet {
        let mut data = DataSet::default();
        data.insert_node(Node::new(100, 10.0, 20.0));
        data.insert_node(Node::new(101, 10.1, 20.1));
        data
    }

    #[test]
    fn runs_add_move_tag_and_undo() {
        let editor = run_script(
            sample(),
            "add_node a 11 21\ntag_set a amenity bench\nmove_node a 11.5 21.5\nundo\n",
        )
        .unwrap();
        assert_eq!(editor.data.node(-1).unwrap().lat, 11.0);
        assert_eq!(
            editor.data.node(-1).unwrap().tags.get("amenity"),
            Some("bench")
        );
        assert_eq!(editor.undo_len(), 2);
        assert_eq!(editor.redo_len(), 1);
        assert!(dump(&editor).contains("node -1 11.0000000 21.0000000 [amenity=bench]"));
    }

    #[test]
    fn reports_line_numbers() {
        let error = run_script(sample(), "add_node a 1 2\nfrobnicate\n").unwrap_err();
        assert_eq!(error.line, 2);
        assert!(error.message.contains("frobnicate"));
    }
}
