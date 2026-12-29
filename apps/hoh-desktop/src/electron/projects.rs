//! Electron's desktop commands run on blocking workers. Resolve each project with the
//! engine before handing its checked root and directory identity to the native operations.
use crate::{
    agent_sessions, folders, git_workspace as git, keybindings_file as keys, managed_projects,
    project_files::{self as files, FileError, PrivateDirectory},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};

fn arg<'a, T: Deserialize<'a>>(args: &'a Value, key: &str) -> Result<T, Value> {
    T::deserialize(&args[key]).map_err(|_| json!(format!("Invalid project argument: {key}")))
}

fn response(value: impl Serialize) -> Result<Value, Value> {
    serde_json::to_value(value).map_err(|_| json!("Could not encode the project response."))
}

pub(super) fn call(host: &super::Host, cmd: &str, a: &Value) -> Result<Value, Value> {
    let secrets = host.chat_secrets.directory();
    let private = || PrivateDirectory::new(secrets);
    let resolve = |cwd: &str| {
        files::project_root(&host.engine, cwd).map_err(|reason| json!(FileError::operation(reason)))
    };
    let key_file = || host.config_dir.join(keys::NAME);

    match cmd {
        "browse_folders" => response(folders::list_folders(
            arg(a, "partialPath")?,
            arg(a, "cwd")?,
            &host.home,
        )?),
        "new_projects_root" => response(managed_projects::root(&host.home)?),
        "create_named_project" => response(managed_projects::create(
            &host.home,
            arg(a, "name")?,
            arg(a, "slug")?,
        )?),
        "scan_agent_session_projects" => Ok(agent_sessions::scan(&host.home)?),
        "keybindings_read" => response(keys::snapshot(&key_file()).map_err(|e| e.to_string())?),
        "keybindings_write" => response(
            keys::write(&key_file(), arg(a, "revision")?, arg(a, "contents")?)
                .map_err(|e| e.to_string())?,
        ),
        "keybindings_open" => {
            keys::open(&key_file(), arg(a, "editor")?)?;
            Ok(Value::Null)
        }
        "project_action_run" => response(host.actions.run_confirmed(
            &host.engine,
            secrets,
            arg(a, "request")?,
            |title, details| host.confirm(&format!("{title}\n\n{details}")),
        )?),
        "project_action_status" => {
            response(host.actions.status(arg(a, "threadId")?, arg(a, "stop")?))
        }
        "project_git" | "project_git_write" | "project_worktree" => {
            let private = private();
            let open = || -> Result<_, String> {
                let cwd = a["cwd"].as_str().ok_or("Missing project folder.")?;
                let (root, identity) = files::project_root(&host.engine, cwd)?;
                if private.overlaps(&root) {
                    return Err("Git is unavailable in a folder containing Atelier data.".into());
                }
                let directory = files::open_project_directory(&root, identity)?;
                Ok((directory, root))
            };
            let (directory, root) = open().map_err(|reason| {
                if cmd == "project_git_write" {
                    json!(git::GitMutationError::from(reason))
                } else {
                    Value::String(reason)
                }
            })?;
            match cmd {
                "project_git" => Ok(git::query(directory, &root, arg(a, "query")?)?),
                "project_git_write" => git::mutate(
                    directory,
                    &root,
                    &host.home,
                    arg(a, "mutation")?,
                    arg(a, "identity")?,
                )
                .map_err(|error| json!(error)),
                _ => response(git::checkout_worktree(
                    directory,
                    &root,
                    &host.home,
                    arg(a, "request")?,
                    &private,
                )?),
            }
        }
        "project_list_entries" => {
            let (root, identity) = resolve(arg(a, "cwd")?)?;
            response(
                files::list(&root, identity, arg(a, "directoryPath")?, &private())
                    .map_err(|error| json!(error))?,
            )
        }
        "project_search_contents" => {
            static SEARCH_REQUEST: AtomicU64 = AtomicU64::new(0);
            let input: files::ProjectContentSearch = arg(a, "input")?;
            let request = SEARCH_REQUEST.fetch_add(1, Ordering::Relaxed) + 1;
            let (root, identity) = resolve(&input.cwd)?;
            response(
                files::search_contents(&root, identity, &private(), &input, || {
                    SEARCH_REQUEST.load(Ordering::Relaxed) != request
                })
                .map_err(|error| json!(error))?,
            )
        }
        "project_read_file" => {
            let (root, identity) = resolve(arg(a, "cwd")?)?;
            response(
                files::read_preview(
                    &root,
                    identity,
                    arg(a, "path")?,
                    arg(a, "allowMissing")?,
                    arg::<Option<bool>>(a, "externalPreview")?.unwrap_or(false),
                    &private(),
                )
                .map_err(|error| json!(error))?,
            )
        }
        "project_read_icon" => {
            let (root, identity) = resolve(arg(a, "cwd")?)?;
            response(
                files::read_icon(&root, identity, arg(a, "path")?, &private())
                    .map_err(|error| json!(error))?,
            )
        }
        "project_write_file" => {
            let input: files::ProjectWriteText = arg(a, "input")?;
            let (root, identity) = resolve(&input.cwd)?;
            response(
                files::write_text(&root, identity, input, &private())
                    .map_err(|error| json!(error))?,
            )
        }
        "project_save_plan" => {
            let (root, identity) = resolve(arg(a, "cwd")?)?;
            response(
                files::save_plan(
                    &root,
                    identity,
                    arg(a, "path")?,
                    arg(a, "contents")?,
                    &private(),
                )
                .map_err(|error| json!(error))?,
            )
        }
        "project_available_editors" => response(files::available_editors()),
        "project_open_in_editor" => {
            let (root, identity) = files::project_root(&host.engine, arg(a, "cwd")?)?;
            files::open_editor(
                &root,
                identity,
                arg(a, "path")?,
                arg(a, "editor")?,
                arg(a, "position")?,
                &private(),
            )?;
            Ok(Value::Null)
        }
        _ => Err(json!("Unknown command")),
    }
}
