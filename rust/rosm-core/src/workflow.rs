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
use crate::model::Tags;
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

/// Runs a workflow script file over an OSM XML file.
pub fn run_file(input: &Path, script: &Path) -> Result<Editor, Box<dyn std::error::Error>> {
    let data = xml::read_file(input)?;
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
