use clap::{Arg, ArgAction, ArgMatches, Command, FromArgMatches, Subcommand};
use seevon_application::{
    CallerInfo, HybridBackend,
    gitlab_ops::{Operation, READ_OPERATIONS, WRITE_OPERATIONS},
};
use seevon_core::Result;
use serde_json::{Map, Value, json};

use crate::output::print_json;

#[derive(Debug)]
pub struct ManagementCommand<const WRITE: bool> {
    operation: &'static str,
    arguments: Value,
}

impl<const WRITE: bool> ManagementCommand<WRITE> {
    fn operations() -> &'static [Operation] {
        if WRITE {
            WRITE_OPERATIONS
        } else {
            READ_OPERATIONS
        }
    }

    pub async fn run(self, backend: &HybridBackend, caller: &CallerInfo) -> Result<()> {
        let method = if WRITE { "gl_write" } else { "gl_read" };
        let result = backend
            .call(
                caller,
                method,
                json!({"action":self.operation,"arguments":self.arguments}),
            )
            .await?;
        print_json(&result);
        Ok(())
    }
}

impl<const WRITE: bool> Subcommand for ManagementCommand<WRITE> {
    fn augment_subcommands(command: Command) -> Command {
        Self::operations()
            .iter()
            .fold(command.subcommand_required(true), |command, operation| {
                let schema = operation.parameters();
                let name = operation.name.replace('_', "-");
                let mut subcommand = Command::new(name).about(operation.description);
                if operation.name.contains('_') {
                    subcommand = subcommand.alias(operation.name);
                }
                let subcommand = schema["properties"].as_object().unwrap().iter().fold(
                    subcommand,
                    |command, (name, property)| {
                        let mut arg = Arg::new(name.clone())
                            .long(name.replace('_', "-"))
                            .required(
                                schema["required"]
                                    .as_array()
                                    .unwrap()
                                    .iter()
                                    .any(|field| field == name),
                            );
                        if let Some(description) = property["description"].as_str() {
                            arg = arg.help(description.to_owned());
                        }
                        let arg = match property["type"].as_str() {
                            Some("integer") => arg.value_parser(clap::value_parser!(u64)),
                            Some("boolean") => arg.value_parser(clap::value_parser!(bool)),
                            Some("array") if property["items"]["type"] == "integer" => arg
                                .value_parser(clap::value_parser!(u64))
                                .action(ArgAction::Append)
                                .help("Repeat for multiple IDs. Use 0 to clear assignments."),
                            Some("array") => arg
                                .value_name("JSON")
                                .help("JSON file changes, or @path to read JSON from a file"),
                            _ => arg,
                        };
                        command.arg(arg)
                    },
                );
                command.subcommand(subcommand)
            })
    }

    fn augment_subcommands_for_update(command: Command) -> Command {
        Self::augment_subcommands(command)
    }

    fn has_subcommand(name: &str) -> bool {
        Self::operations()
            .iter()
            .any(|op| op.name == name || op.name.replace('_', "-") == name)
    }
}

impl<const WRITE: bool> FromArgMatches for ManagementCommand<WRITE> {
    fn from_arg_matches(matches: &ArgMatches) -> std::result::Result<Self, clap::Error> {
        let invalid =
            |message: String| clap::Error::raw(clap::error::ErrorKind::ValueValidation, message);
        let (name, args) = matches
            .subcommand()
            .ok_or_else(|| invalid("缺少 GitLab 子命令".into()))?;
        let operation = Self::operations()
            .iter()
            .find(|op| op.name == name || op.name.replace('_', "-") == name)
            .ok_or_else(|| invalid(format!("未知的 GitLab 操作：{name}")))?;
        let schema = operation.parameters();
        let mut arguments = Map::new();
        for (name, property) in schema["properties"].as_object().unwrap() {
            let value = match property["type"].as_str() {
                Some("integer") => args.get_one::<u64>(name).map(|x| json!(x)),
                Some("boolean") => args.get_one::<bool>(name).map(|x| json!(x)),
                Some("array") if property["items"]["type"] == "integer" => args
                    .get_many::<u64>(name)
                    .map(|ids| json!(ids.copied().collect::<Vec<_>>())),
                Some("array") => args
                    .get_one::<String>(name)
                    .map(|raw| {
                        let content = if let Some(path) = raw.strip_prefix('@') {
                            std::fs::read_to_string(path)
                                .map_err(|error| invalid(error.to_string()))?
                        } else {
                            raw.clone()
                        };
                        serde_json::from_str(&content)
                            .map_err(|error| invalid(format!("{name}: {error}")))
                    })
                    .transpose()?,
                _ => args.get_one::<String>(name).map(|x| json!(x)),
            };
            if let Some(value) = value {
                arguments.insert(name.clone(), value);
            }
        }
        Ok(Self {
            operation: operation.name,
            arguments: Value::Object(arguments),
        })
    }

    fn update_from_arg_matches(
        &mut self,
        matches: &ArgMatches,
    ) -> std::result::Result<(), clap::Error> {
        *self = Self::from_arg_matches(matches)?;
        Ok(())
    }
}

pub async fn paginated(
    backend: &HybridBackend,
    caller: &CallerInfo,
    action: &str,
    mut arguments: Value,
    page: Option<u32>,
    per_page: Option<u32>,
) -> Result<()> {
    let fields = arguments
        .as_object_mut()
        .expect("GitLab arguments are an object");
    fields.retain(|_, value| !value.is_null());
    if let Some(page) = page {
        fields.insert("page".into(), json!(page));
    }
    if let Some(per_page) = per_page {
        fields.insert("per_page".into(), json!(per_page));
    }
    print_json(
        &backend
            .call(
                caller,
                "gl_read",
                json!({"action":action,"arguments":arguments}),
            )
            .await?,
    );
    Ok(())
}
