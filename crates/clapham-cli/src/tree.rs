use std::collections::{BTreeMap, BTreeSet};

use clap::{Arg, ArgMatches, Command};
use clapham::{Operation, Refusal, Resolution};

use crate::{configuration, input::Field};

pub(crate) const JSON: &str = "cli:json";

/// Root commands the command line provides itself.
const BUILT_INS: [&str; 2] = ["describe", "completions"];

#[derive(Debug, Clone, Default)]
pub(crate) struct Node {
    pub(crate) operation: Option<String>,
    pub(crate) fields: Vec<Field>,
    about: Option<String>,
    /// The operation's effect, present when the node carries the operation's arguments.
    effect: Option<String>,
    children: BTreeMap<String, Node>,
}

/// An operation's help text: its title, if any, then its description.
fn about(title: Option<&str>, description: &str) -> String {
    title.map_or_else(
        || description.to_owned(),
        |title| format!("{title}\n\n{description}"),
    )
}

impl Node {
    /// The whole tree of `operations`, each with its arguments.
    pub(crate) fn from_operations<'a>(
        operations: impl IntoIterator<Item = &'a Operation>,
    ) -> Result<Self, Refusal> {
        let mut root = Self::default();
        for operation in operations {
            let mut node = &mut root;
            for segment in operation.name.as_str().split('.') {
                node = node.child(segment, operation.name.as_str())?;
            }
            node.carry(operation)?;
        }
        root.check_built_ins()?;
        // Keep the complete built-in path as well as its top-level spelling.
        if let Some(describe) = root
            .children
            .get("clapham")
            .and_then(|node| node.children.get("describe"))
            .cloned()
        {
            root.children.insert("describe".into(), describe);
        }
        Ok(root)
    }

    /// The path to one resolved node: `path` names the commands leading to it, the node
    /// carries its operation's arguments when it is an operation, and its children are
    /// listed with their help text. `describe` is the root `describe` command's summary.
    pub(crate) fn from_resolution(
        path: &[String],
        resolution: &Resolution,
        describe: Option<&Operation>,
    ) -> Result<Self, Refusal> {
        let name = resolution
            .operation
            .as_ref()
            .map(|operation| operation.name.to_string());
        let mut root = Self::default();
        let mut node = &mut root;
        for segment in path {
            node = node.child(segment, name.as_deref().unwrap_or(segment))?;
        }
        if let Some(operation) = &resolution.operation {
            node.carry(operation)?;
        }
        for child in &resolution.children {
            let listed = node.child(&child.segment, &child.segment)?;
            if child.operation {
                listed.operation = Some(child.segment.clone());
                listed.about = Some(about(
                    child.title.as_deref(),
                    child.description.as_deref().unwrap_or_default(),
                ));
            }
        }
        if path.is_empty() {
            root.check_built_ins()?;
            if let Some(describe) = describe {
                let listed = root.child("describe", "describe")?;
                listed.operation = Some(describe.name.to_string());
                listed.about = Some(about(describe.title.as_deref(), &describe.description));
            }
        }
        Ok(root)
    }

    fn child(&mut self, segment: &str, operation: &str) -> Result<&mut Self, Refusal> {
        if !valid_name(segment) {
            return Err(configuration(format!(
                "operation {operation} has an unrepresentable command segment",
            )));
        }
        Ok(self.children.entry(segment.into()).or_default())
    }

    /// Give this node `operation`'s help and arguments.
    fn carry(&mut self, operation: &Operation) -> Result<(), Refusal> {
        let effect = serde_json::to_value(operation.effect).expect("effects serialise");
        self.operation = Some(operation.name.to_string());
        self.fields = crate::input::fields(operation)?;
        self.about = Some(about(operation.title.as_deref(), &operation.description));
        self.effect = Some(effect.as_str().expect("effect is a string").to_owned());
        Ok(())
    }

    fn check_built_ins(&self) -> Result<(), Refusal> {
        for name in BUILT_INS {
            if self.children.contains_key(name) {
                return Err(configuration(format!(
                    "{name} collides with a built-in command"
                )));
            }
        }
        Ok(())
    }

    pub(crate) fn command(&self, name: &str) -> Result<Command, Refusal> {
        if name.trim().is_empty() {
            return Err(configuration("the command name is empty"));
        }
        let mut command = Command::new(name.to_owned())
            .disable_help_subcommand(true)
            .subcommand_precedence_over_arg(true);
        if let Some(effect) = &self.effect {
            command = command
                .about(self.about.clone().unwrap_or_default())
                .after_help(format!("Effect: {effect}"))
                .subcommand_negates_reqs(true)
                .args_conflicts_with_subcommands(true)
                .arg(
                    Arg::new(JSON)
                        .long("json")
                        .value_name("DOCUMENT|-")
                        .help("Supply the whole input object as JSON, or - to read stdin")
                        .conflicts_with_all(self.fields.iter().map(|field| field.id.clone())),
                );
            for field in &self.fields {
                let mut arg = Arg::new(field.id.clone())
                    .value_name(field.kind.value_name())
                    .help(field.help.clone());
                arg = if let Some(index) = field.position {
                    arg.index(index).value_name(field.property.clone())
                } else {
                    arg.long(field.flag.clone())
                };
                if field.required {
                    arg = arg.required_unless_present(JSON);
                }
                if field.kind.numeric() {
                    arg = arg.allow_negative_numbers(true);
                }
                command = command.arg(arg);
            }
        } else if let Some(about) = &self.about {
            // A listed operation: its help appears in its parent's command list.
            command = command.about(about.clone());
        } else if !self.children.is_empty() {
            command = command.subcommand_required(true);
        }
        for (segment, child) in &self.children {
            command = command.subcommand(child.command(segment)?);
        }
        Ok(command)
    }

    pub(crate) fn selected<'a>(&'a self, matches: &'a ArgMatches) -> (&'a Node, &'a ArgMatches) {
        let mut node = self;
        let mut matches = matches;
        while let Some((name, child)) = matches.subcommand() {
            node = &node.children[name];
            matches = child;
        }
        (node, matches)
    }
}

pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '=')
}

pub(crate) fn check_flags(fields: &[Field]) -> Result<(), Refusal> {
    let mut flags = BTreeSet::from(["help", "json", "yes", "dry-run", "timeout", "format", "raw"]);
    for field in fields.iter().filter(|field| field.position.is_none()) {
        if !valid_name(&field.flag) || !flags.insert(&field.flag) {
            return Err(configuration(format!(
                "unrepresentable or colliding flag --{}; use a different property name",
                field.flag
            )));
        }
    }
    Ok(())
}
