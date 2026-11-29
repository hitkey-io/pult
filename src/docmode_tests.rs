//! Documentation mode on real git repositories.

use super::*;

struct Project {
    data: PathBuf,
    folder: PathBuf,
}

const EXE: &str = "/opt/pult/pult";

fn sh(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

fn init(repo: &Path) {
    fs::create_dir_all(repo.join("src")).unwrap();
    sh(repo, &["init", "-q", "-b", "main"]);
    sh(repo, &["config", "user.email", "t@localhost"]);
    sh(repo, &["config", "user.name", "T"]);
    fs::write(repo.join("src/a.rs"), "a\n").unwrap();
    fs::write(repo.join("src/b.rs"), "b\n").unwrap();
    sh(repo, &["add", "-A"]);
    sh(repo, &["commit", "-qm", "one"]);
}

impl Project {
    /// A project folder that is one repository, with the mode on.
    fn new(tag: &str) -> Self {
        let base = std::env::temp_dir().join(format!("pult-docmode-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let project = Project { data: base.join("data"), folder: base.join("shop") };
        fs::create_dir_all(&project.data).unwrap();
        init(&project.folder);
        let folder = real(&project.folder);
        let project = Project { folder, ..project };
        project.on(&["."]);
        project
    }

    fn on(&self, repos: &[&str]) {
        let config = Config { enabled: true, repos: repos.iter().map(|repo| repo.to_string()).collect(), precommit: false };
        apply(&self.data, &self.folder, &config, Path::new(EXE)).unwrap();
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.folder.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn page(&self, name: &str, covers: &str, body: &str) {
        let title = name.to_uppercase();
        self.write(
            &format!("docs/explanation/{name}.md"),
            &format!("---\ntitle: {title}\nkind: explanation\nsummary: About {name}.\ncovers: [{covers}]\n---\n\n# {title}\n\n{body}\n"),
        );
    }

    fn event_in(&self, cwd: &Path, name: &str, session: &str, extra: Value) -> Option<Value> {
        let mut event = json!({"hook_event_name": name, "session_id": session, "cwd": cwd});
        event.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap_or_default());
        handle(&self.data, &event, Path::new(EXE), now())
    }

    fn event(&self, name: &str, session: &str) -> Option<Value> {
        self.event_in(&self.folder, name, session, json!({}))
    }

    /// The session's editing tool writes a file.
    fn edit(&self, session: &str, path: &str, text: &str) {
        self.write(path, text);
        self.event_in(&self.folder, "PostToolUse", session, json!({"tool_name": "Edit", "tool_input": {"file_path": self.folder.join(path)}}));
    }

    /// `Some(reason)` — the turn isn't let go.
    fn stop(&self, session: &str) -> Option<String> {
        self.event("Stop", session).map(|answer| {
            assert_eq!(answer["decision"], "block");
            answer["reason"].as_str().unwrap().to_string()
        })
    }

    fn debt(&self) -> Vec<String> {
        load_state(&self.data, &self.folder).debt.into_iter().collect()
    }
}

#[test]
fn what_was_there_when_the_mode_was_switched_on_is_not_owed() {
    let base = std::env::temp_dir().join(format!("pult-docmode-before-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let project = Project { data: base.join("data"), folder: base.join("shop") };
    init(&project.folder);
    project.write("src/a.rs", "changed before\n");
    project.on(&["."]);
    project.event("UserPromptSubmit", "s");
    assert_eq!(project.stop("s"), None);
    assert!(project.debt().is_empty());
    let settings = fs::read_to_string(project.folder.join("docs/.docs.toml")).unwrap();
    assert!(standard::parse_settings(&settings).is_ok());
    assert!(fs::read_to_string(project.folder.join(".git/info/exclude")).unwrap().contains("/.pult/"));
}

#[test]
fn a_turn_is_let_go_only_when_its_change_is_documented() {
    let project = Project::new("gate");
    project.event("UserPromptSubmit", "s");
    project.edit("s", "src/a.rs", "two\n");
    let reason = project.stop("s").expect("undocumented");
    assert!(reason.contains("src/a.rs — no page covers it") && reason.contains("docs_skip"), "{reason}");

    project.page("a", "src/a.rs", "How a works.");
    assert_eq!(project.stop("s"), None);
    assert!(project.debt().is_empty());
    let index = fs::read_to_string(project.folder.join("docs/README.md")).unwrap();
    assert!(index.contains("[A](explanation/a.md) — About a."), "{index}");

    // The next change needs the page again.
    project.event("UserPromptSubmit", "s");
    project.edit("s", "src/a.rs", "three\n");
    let reason = project.stop("s").expect("the page is stale");
    assert!(reason.contains("src/a.rs — update docs/explanation/a.md"), "{reason}");
    project.page("a", "src/a.rs", "How a works now.");
    assert_eq!(project.stop("s"), None);
}

#[test]
fn a_reason_takes_the_place_of_documentation_once() {
    let project = Project::new("skip");
    project.event("UserPromptSubmit", "s");
    project.edit("s", "src/a.rs", "formatted\n");
    assert!(project.stop("s").is_some());
    let files = vec!["src/a.rs".to_string()];
    assert!(skip(&project.data, &project.folder, &files, "Small change").is_err());
    assert!(skip(&project.data, &project.folder, &files, "will document later").is_err());
    let unknown = skip(&project.data, &project.folder, &["src/b.rs".to_string()], "Formatting only, no change in behavior.");
    assert!(unknown.unwrap_err().contains("src/b.rs"));
    skip(&project.data, &project.folder, &files, "Formatting only, no change in behavior.").unwrap();
    assert_eq!(project.stop("s"), None);
    let recorded = skips(&project.folder);
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].files, ["shop/src/a.rs"]);

    project.event("UserPromptSubmit", "s");
    project.edit("s", "src/a.rs", "another change\n");
    assert!(project.stop("s").is_some(), "the reason was for the earlier state of the file");
}

#[test]
fn after_three_refusals_the_turn_goes_and_the_debt_stays() {
    let project = Project::new("limit");
    project.event("UserPromptSubmit", "s");
    project.edit("s", "src/a.rs", "two\n");
    for _ in 0..3 {
        assert!(project.stop("s").is_some());
    }
    assert_eq!(project.stop("s"), None);
    assert_eq!(project.debt(), ["src/a.rs"]);

    // Between turns the person edits another file: that is not debt, and the old debt stays.
    project.write("src/b.rs", "by hand\n");
    let context = project.event("UserPromptSubmit", "s").unwrap();
    assert!(context["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("src/a.rs"));
    assert_eq!(project.stop("s"), None, "an old debt doesn't hold a new turn that didn't touch it");
    assert_eq!(project.debt(), ["src/a.rs"]);
    assert_eq!(status(&project.data, &project.folder)[0].debt, ["src/a.rs"]);
}

#[test]
fn a_cut_off_turn_is_asked_for_on_the_next_one() {
    let project = Project::new("cut");
    project.event("UserPromptSubmit", "s");
    project.edit("s", "src/a.rs", "two\n");
    // Interrupted: no Stop.
    project.event("UserPromptSubmit", "s");
    assert!(project.stop("s").expect("still its own").contains("src/a.rs"));
}

#[test]
fn a_session_that_ends_mid_turn_leaves_debt() {
    let project = Project::new("end");
    project.event("UserPromptSubmit", "s");
    project.edit("s", "src/a.rs", "two\n");
    assert!(project.event("SessionEnd", "s").is_none());
    assert_eq!(project.debt(), ["src/a.rs"]);
    // The next session's start hears the standard and the debt.
    let started = project.event("SessionStart", "t").unwrap();
    let text = started["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    assert!(text.contains("# Documentation Standard") && text.contains("Still undocumented") && text.contains("src/a.rs"), "{text}");
}

#[test]
fn a_change_by_a_shell_command_counts_when_one_session_is_at_work() {
    let project = Project::new("bash");
    project.event("UserPromptSubmit", "s");
    project.write("src/b.rs", "generated\n");
    assert!(project.stop("s").expect("no tool hook, still its change").contains("src/b.rs"));
}

#[test]
fn with_two_sessions_at_work_an_authorless_change_holds_nobody() {
    let project = Project::new("two");
    project.event("UserPromptSubmit", "one");
    project.event("UserPromptSubmit", "two");
    project.edit("one", "src/a.rs", "by one\n");
    project.write("src/b.rs", "by a command\n");
    assert_eq!(project.stop("two"), None, "neither its own file nor an authorless one");
    assert!(project.debt().contains(&"src/b.rs".to_string()));
    let reason = project.stop("one").expect("its own file");
    assert!(reason.contains("src/a.rs"), "{reason}");
}

#[test]
fn what_is_documented_moves_on_while_the_rest_stays_owed() {
    let project = Project::new("partial");
    project.page("a", "src/a.rs", "A.");
    project.page("b", "src/b.rs", "B.");
    project.event("UserPromptSubmit", "s");
    assert_eq!(project.stop("s"), None);

    project.event("UserPromptSubmit", "s");
    project.edit("s", "src/a.rs", "two\n");
    project.edit("s", "src/b.rs", "two\n");
    project.page("a", "src/a.rs", "A, again.");
    let reason = project.stop("s").unwrap();
    assert!(reason.contains("src/b.rs") && !reason.contains("- src/a.rs"), "{reason}");
    assert_eq!(project.debt(), ["src/b.rs"]);
    project.page("b", "src/b.rs", "B, again.");
    assert_eq!(project.stop("s"), None);
    assert!(project.debt().is_empty());
}

#[test]
fn a_deleted_file_needs_its_page_changed() {
    let project = Project::new("delete");
    project.page("b", "src/b.rs", "B.");
    project.event("UserPromptSubmit", "s");
    assert_eq!(project.stop("s"), None);
    project.event("UserPromptSubmit", "s");
    fs::remove_file(project.folder.join("src/b.rs")).unwrap();
    let reason = project.stop("s").unwrap();
    assert!(reason.contains("src/b.rs") && reason.contains("matches no file"), "{reason}");
    fs::remove_file(project.folder.join("docs/explanation/b.md")).unwrap();
    assert_eq!(project.stop("s"), None);
}

#[test]
fn faults_that_were_there_before_do_not_hold_a_turn() {
    let project = Project::new("old-faults");
    project.write("README.md", "# Old readme without a link\n");
    project.event("UserPromptSubmit", "s");
    assert_eq!(project.stop("s"), None);
    let shown = &status(&project.data, &project.folder)[0];
    assert!(shown.faults.iter().any(|(path, _)| path == "README.md"), "shown, not demanded");

    project.event("UserPromptSubmit", "s");
    project.edit("s", "README.md", "# Still without a link\n");
    assert!(project.stop("s").unwrap().contains("README.md: no link to docs/README.md"));
}

#[test]
fn a_session_in_a_worktree_is_checked_there() {
    let project = Project::new("worktree");
    sh(&project.folder, &["add", "-A"]);
    sh(&project.folder, &["commit", "-qm", "docs"]);
    let tree = project.folder.join(".claude/worktrees/task");
    sh(&project.folder, &["worktree", "add", "-q", "-b", "task", tree.to_str().unwrap()]);
    project.event_in(&tree, "UserPromptSubmit", "s", json!({}));
    fs::write(tree.join("src/a.rs"), "in the worktree\n").unwrap();
    let answer = project.event_in(&tree, "Stop", "s", json!({})).expect("blocked in the worktree");
    assert!(answer["reason"].as_str().unwrap().contains("src/a.rs"));
}

#[test]
fn only_the_chosen_repositories_are_checked() {
    let base = std::env::temp_dir().join(format!("pult-docmode-many-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let folder = base.join("platform");
    init(&folder.join("api"));
    init(&folder.join("web"));
    fs::create_dir_all(folder.join("web/node_modules/dep/.git")).unwrap();
    let project = Project { data: base.join("data"), folder: real(&folder) };
    assert_eq!(repositories(&project.folder), ["api", "web"]);
    project.on(&["api"]);
    assert!(!project.folder.join("web/docs").exists());
    project.event("UserPromptSubmit", "s");
    project.write("web/src/a.rs", "not watched\n");
    assert_eq!(project.stop("s"), None);
    project.event("UserPromptSubmit", "s");
    project.write("api/src/a.rs", "watched\n");
    assert!(project.stop("s").unwrap().contains("Repository api"));
}

#[test]
fn a_commit_is_checked_for_what_it_holds() {
    let project = Project::new("commit");
    let check = || check_staged(&project.data, &project.folder).unwrap();
    sh(&project.folder, &["add", "-A"]);
    assert_eq!(check(), Vec::<String>::new(), "only the mode's own files");
    sh(&project.folder, &["commit", "-qm", "docs"]);
    project.write("src/a.rs", "by hand\n");
    sh(&project.folder, &["add", "-A"]);
    assert!(check().join("\n").contains("src/a.rs — no page covers it"));
    project.page("a", "src/a.rs", "A.");
    assert!(!check().is_empty(), "the page is written but not staged");
    sh(&project.folder, &["add", "-A"]);
    assert_eq!(check(), Vec::<String>::new());
}

#[test]
fn what_passed_in_a_session_can_be_committed_on_its_own() {
    let project = Project::new("settled");
    sh(&project.folder, &["add", "-A"]);
    sh(&project.folder, &["commit", "-qm", "docs"]);
    project.event("UserPromptSubmit", "s");
    project.edit("s", "src/a.rs", "two\n");
    project.page("a", "src/a.rs", "A.");
    assert_eq!(project.stop("s"), None);
    sh(&project.folder, &["add", "docs"]);
    sh(&project.folder, &["commit", "-qm", "pages first"]);
    sh(&project.folder, &["add", "src/a.rs"]);
    assert_eq!(check_staged(&project.data, &project.folder).unwrap(), Vec::<String>::new());
}

#[test]
fn a_hook_of_ones_own_is_never_touched() {
    let project = Project::new("precommit");
    let hook = project.folder.join(".git/hooks/pre-commit");
    set_precommit(&project.folder, true, Path::new(EXE)).unwrap();
    assert!(fs::read_to_string(&hook).unwrap().contains("docs check --staged"));
    set_precommit(&project.folder, false, Path::new(EXE)).unwrap();
    assert!(!hook.exists());
    fs::write(&hook, "#!/bin/sh\necho mine\n").unwrap();
    assert_eq!(precommit_taken(&project.folder), Some(HookTaken::Foreign));
    set_precommit(&project.folder, true, Path::new(EXE)).unwrap();
    set_precommit(&project.folder, false, Path::new(EXE)).unwrap();
    assert_eq!(fs::read_to_string(&hook).unwrap(), "#!/bin/sh\necho mine\n");
    sh(&project.folder, &["config", "core.hooksPath", ".husky"]);
    assert_eq!(precommit_taken(&project.folder), Some(HookTaken::HooksPath));
}

#[test]
fn nothing_is_written_when_a_repository_cannot_take_the_files() {
    let base = std::env::temp_dir().join(format!("pult-docmode-nowrite-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let folder = base.join("platform");
    init(&folder.join("api"));
    init(&folder.join("web"));
    fs::write(folder.join("web/docs"), "a file where the folder has to be").unwrap();
    let config = Config { enabled: true, repos: vec!["api".into(), "web".into()], precommit: false };
    assert!(apply(&base.join("data"), &folder, &config, Path::new(EXE)).is_err());
    assert!(!folder.join("api/docs/.docs.toml").exists() && !folder.join(".pult/docmode.json").exists());
}

#[test]
fn broken_settings_stop_the_check_and_hold_nothing() {
    let project = Project::new("broken");
    project.event("UserPromptSubmit", "s");
    project.edit("s", "src/a.rs", "two\n");
    project.write("docs/.docs.toml", "standard = 1\nignore = [\n");
    assert_eq!(project.stop("s"), None);
    assert_eq!(status(&project.data, &project.folder)[0].broken, Some(Broken::Settings(SettingsError::Syntax(2))));
}

#[test]
fn the_sessions_settings_keep_what_was_there_and_add_the_hooks() {
    let project = Project::new("settings");
    let path = session_settings(&project.data, r#"{"worktree":{"bgIsolation":"none"}}"#, Path::new(EXE)).unwrap();
    let settings: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(settings["worktree"]["bgIsolation"], "none");
    assert_eq!(settings["disableAllHooks"], false);
    assert_eq!(settings["hooks"]["Stop"][0]["hooks"][0]["command"], format!("'{EXE}' docs hook"));
    assert_eq!(settings["hooks"]["PostToolUse"][0]["matcher"], "Edit|Write|MultiEdit|NotebookEdit");
    assert_eq!(session_settings(&project.data, &path, Path::new(EXE)).unwrap(), path, "the same settings, the same file");
}

#[test]
fn nothing_is_said_where_the_mode_is_off() {
    let project = Project::new("off");
    let config = Config { enabled: false, repos: vec![".".into()], precommit: false };
    apply(&project.data, &project.folder, &config, Path::new(EXE)).unwrap();
    assert!(project.event("SessionStart", "s").is_none());
    assert!(project.folder.join("docs/.docs.toml").exists(), "docs stay as they are");
}

#[test]
fn a_page_written_by_hand_between_turns_pays_the_debt() {
    let project = Project::new("hand-page");
    project.event("UserPromptSubmit", "s");
    project.edit("s", "src/a.rs", "two\n");
    project.event("SessionEnd", "s");
    assert_eq!(project.debt(), ["src/a.rs"]);
    project.page("a", "src/a.rs", "Written by the owner.");
    assert!(status(&project.data, &project.folder)[0].debt.is_empty(), "the card sees it at once");
    project.event("UserPromptSubmit", "t");
    assert_eq!(project.stop("t"), None);
    assert!(project.debt().is_empty());
}
