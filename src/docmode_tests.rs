//! Documentation mode on real git repositories.

use super::*;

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
    // Each repository its own first commit: two made in the same second with the same files would be one to git.
    fs::write(repo.join("NAME"), repo.display().to_string()).unwrap();
    sh(repo, &["add", "-A"]);
    sh(repo, &["commit", "-qm", "one"]);
}

fn base(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pult-docmode-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    real(&dir)
}

struct Repo {
    data: PathBuf,
    path: PathBuf,
}

impl Repo {
    /// A repository with the mode on, the session working in it.
    fn new(tag: &str) -> Self {
        let dir = base(tag);
        let repo = Repo { data: dir.join("data"), path: dir.join("shop") };
        init(&repo.path);
        repo.on();
        repo
    }

    fn on(&self) {
        switch_on(&self.data, &self.path, false, Path::new(EXE)).unwrap();
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.path.join(path);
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
        self.event_in(&self.path, name, session, json!({}))
    }

    /// The session's editing tool writes a file (of this repository, from a session in `cwd`).
    fn edit_from(&self, cwd: &Path, session: &str, path: &str, text: &str) -> Option<Value> {
        let file = self.path.join(path);
        let input = json!({"tool_name": "Edit", "tool_input": {"file_path": file}});
        self.event_in(cwd, "PreToolUse", session, input.clone());
        self.write(path, text);
        self.event_in(cwd, "PostToolUse", session, input)
    }

    fn edit(&self, session: &str, path: &str, text: &str) {
        self.edit_from(&self.path, session, path, text);
    }

    /// `Some(reason)` — the turn isn't let go.
    fn stop_in(&self, cwd: &Path, session: &str) -> Option<String> {
        self.event_in(cwd, "Stop", session, json!({})).map(|answer| {
            assert_eq!(answer["decision"], "block");
            answer["reason"].as_str().unwrap().to_string()
        })
    }

    fn stop(&self, session: &str) -> Option<String> {
        self.stop_in(&self.path, session)
    }

    fn debt(&self) -> Vec<String> {
        load_state(&self.data, &self.path).debt.into_iter().collect()
    }

    fn status(&self) -> RepoStatus {
        repo_status(&self.data, &registry(&self.data), &self.path)
    }
}

#[test]
fn remotes_written_differently_are_one_repository() {
    for url in [
        "https://github.com/Hitkey-io/Pult.git",
        "https://user:secret@GitHub.com/Hitkey-io/Pult",
        "git@github.com:Hitkey-io/Pult.git",
        "ssh://git@github.com:22/Hitkey-io/Pult.git/",
    ] {
        assert_eq!(normalize_remote(url), "github.com/Hitkey-io/Pult", "{url}");
    }
}

#[test]
fn what_was_there_when_the_mode_was_switched_on_is_not_owed() {
    let dir = base("before");
    let repo = Repo { data: dir.join("data"), path: dir.join("shop") };
    init(&repo.path);
    repo.write("src/a.rs", "changed before\n");
    repo.on();
    repo.event("UserPromptSubmit", "s");
    assert_eq!(repo.stop("s"), None);
    assert!(repo.debt().is_empty());
    assert!(standard::parse_settings(&fs::read_to_string(repo.path.join("docs/.docs.toml")).unwrap()).is_ok());
    let id = id_of(&repo.data, &repo.path).unwrap();
    assert!(id.starts_with("root:"), "{id}");
    assert!(registry(&repo.data).is_on(&id));
}

#[test]
fn a_turn_is_let_go_only_when_its_change_is_documented() {
    let repo = Repo::new("gate");
    repo.event("UserPromptSubmit", "s");
    repo.edit("s", "src/a.rs", "two\n");
    let reason = repo.stop("s").expect("undocumented");
    assert!(reason.contains("src/a.rs — no page covers it") && reason.contains("docs_skip"), "{reason}");
    repo.page("a", "src/a.rs", "How a works.");
    assert_eq!(repo.stop("s"), None);
    assert!(repo.debt().is_empty());
    let index = fs::read_to_string(repo.path.join("docs/README.md")).unwrap();
    assert!(index.contains("[A](explanation/a.md) — About a."), "{index}");

    repo.event("UserPromptSubmit", "s");
    repo.edit("s", "src/a.rs", "three\n");
    assert!(repo.stop("s").expect("the page is stale").contains("src/a.rs — update docs/explanation/a.md"));
    repo.page("a", "src/a.rs", "How a works now.");
    assert_eq!(repo.stop("s"), None);
}

#[test]
fn the_session_hears_the_standard_at_start_or_at_its_first_edit() {
    let repo = Repo::new("intro");
    let started = repo.event("SessionStart", "s").unwrap();
    assert!(started["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("# Documentation Standard"));
    // A session working elsewhere hears it when it first edits this repository, once.
    let elsewhere = base("intro-elsewhere");
    assert!(repo.event_in(&elsewhere, "SessionStart", "t", json!({})).is_none());
    repo.event_in(&elsewhere, "UserPromptSubmit", "t", json!({}));
    let told = repo.edit_from(&elsewhere, "t", "src/a.rs", "two\n").expect("told on the first edit");
    assert!(told["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("Documentation Standard"));
    assert!(repo.edit_from(&elsewhere, "t", "src/b.rs", "two\n").is_none(), "only once");
}

#[test]
fn a_repository_outside_the_sessions_folder_is_checked_and_earlier_edits_are_not_blamed() {
    let repo = Repo::new("outside");
    let project = base("outside-project");
    // Yesterday, by hand, while no session was in the repository.
    repo.write("src/b.rs", "by hand yesterday\n");
    repo.event_in(&project, "UserPromptSubmit", "s", json!({}));
    repo.edit_from(&project, "s", "src/a.rs", "from the project's session\n");
    let reason = repo.stop_in(&project, "s").expect("its edit in a repository outside its folder");
    assert!(reason.contains("src/a.rs") && !reason.contains("src/b.rs"), "{reason}");
    assert!(reason.contains(&repo.path.display().to_string()));
}

#[test]
fn a_repository_with_the_mode_off_is_not_checked() {
    let dir = base("off");
    let (data, folder) = (dir.join("data"), dir.join("platform"));
    init(&folder.join("api"));
    init(&folder.join("web"));
    switch_on(&data, &folder.join("api"), false, Path::new(EXE)).unwrap();
    assert!(!folder.join("web/docs").exists());
    let api = Repo { data: data.clone(), path: folder.join("api") };
    let web = Repo { data: data.clone(), path: folder.join("web") };
    api.event_in(&folder, "UserPromptSubmit", "s", json!({}));
    web.edit_from(&folder, "s", "src/a.rs", "not watched\n");
    assert_eq!(api.stop_in(&folder, "s"), None);
    api.event_in(&folder, "UserPromptSubmit", "s", json!({}));
    api.edit_from(&folder, "s", "src/a.rs", "watched\n");
    assert!(api.stop_in(&folder, "s").unwrap().contains("Repository api"));
    // A session in the folder above hears about the repository under the mode inside it.
    let started = api.event_in(&folder, "SessionStart", "t", json!({})).unwrap();
    assert!(started["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("api ("));
}

#[test]
fn a_checkout_inside_a_turn_is_not_the_turns_change() {
    let repo = Repo::new("checkout");
    sh(&repo.path, &["add", "-A"]);
    sh(&repo.path, &["commit", "-qm", "docs"]);
    sh(&repo.path, &["checkout", "-qb", "other"]);
    for index in 0..20 {
        repo.write(&format!("src/gen{index}.rs"), "generated\n");
    }
    sh(&repo.path, &["add", "-A"]);
    sh(&repo.path, &["commit", "-qm", "other branch"]);
    sh(&repo.path, &["checkout", "-q", "main"]);
    repo.event("UserPromptSubmit", "s");
    sh(&repo.path, &["checkout", "-q", "other"]);
    repo.edit("s", "src/a.rs", "its own change\n");
    let reason = repo.stop("s").expect("its own edit is still owed");
    assert!(reason.contains("src/a.rs") && !reason.contains("gen"), "{reason}");
}

#[test]
fn a_reason_takes_the_place_of_documentation_once() {
    let repo = Repo::new("skip");
    repo.event("UserPromptSubmit", "s");
    repo.edit("s", "src/a.rs", "formatted\n");
    assert!(repo.stop("s").is_some());
    let files = vec!["src/a.rs".to_string()];
    assert!(skip(&repo.data, &repo.path, &files, "Small change").is_err());
    assert!(skip(&repo.data, &repo.path, &["src/b.rs".to_string()], "Formatting only, no change in behavior.").unwrap_err().contains("src/b.rs"));
    skip(&repo.data, &repo.path, &files, "Formatting only, no change in behavior.").unwrap();
    assert_eq!(repo.stop("s"), None);
    let id = id_of(&repo.data, &repo.path).unwrap();
    let recorded = skips(&repo.data, &id);
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].files, ["src/a.rs"]);
    assert_eq!(repo.status().skips, 1);

    repo.event("UserPromptSubmit", "s");
    repo.edit("s", "src/a.rs", "another change\n");
    assert!(repo.stop("s").is_some(), "the reason was for the earlier state of the file");
}

#[test]
fn after_three_refusals_the_turn_goes_and_the_debt_stays() {
    let repo = Repo::new("limit");
    repo.event("UserPromptSubmit", "s");
    repo.edit("s", "src/a.rs", "two\n");
    for _ in 0..3 {
        assert!(repo.stop("s").is_some());
    }
    assert_eq!(repo.stop("s"), None);
    assert_eq!(repo.debt(), ["src/a.rs"]);
    repo.write("src/b.rs", "by hand\n");
    let context = repo.event("UserPromptSubmit", "s").unwrap();
    assert!(context["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("src/a.rs"));
    assert_eq!(repo.stop("s"), None, "an old debt doesn't hold a new turn that didn't touch it");
    assert_eq!(repo.debt(), ["src/a.rs"]);
    let shown = repo.status();
    assert_eq!(shown.debt, ["src/a.rs"]);
    assert!(shown.unattributed.is_empty(), "its author is known");
}

#[test]
fn a_cut_off_turn_is_asked_for_on_the_next_one() {
    let repo = Repo::new("cut");
    repo.event("UserPromptSubmit", "s");
    repo.edit("s", "src/a.rs", "two\n");
    repo.event("UserPromptSubmit", "s");
    assert!(repo.stop("s").expect("still its own").contains("src/a.rs"));
}

#[test]
fn a_session_that_ends_mid_turn_leaves_debt() {
    let repo = Repo::new("end");
    repo.event("UserPromptSubmit", "s");
    repo.edit("s", "src/a.rs", "two\n");
    assert!(repo.event("SessionEnd", "s").is_none());
    assert_eq!(repo.debt(), ["src/a.rs"]);
    let started = repo.event("SessionStart", "t").unwrap();
    let text = started["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    assert!(text.contains("Still undocumented") && text.contains("src/a.rs"), "{text}");
}

#[test]
fn a_change_by_a_shell_command_counts_when_one_session_is_at_work() {
    let repo = Repo::new("bash");
    repo.event("UserPromptSubmit", "s");
    repo.event("PreToolUse", "s");
    repo.write("src/b.rs", "generated\n");
    assert!(repo.stop("s").expect("no tool hook, still its change").contains("src/b.rs"));
}

#[test]
fn with_two_sessions_at_work_an_authorless_change_holds_nobody() {
    let repo = Repo::new("two");
    repo.event("UserPromptSubmit", "one");
    repo.event("UserPromptSubmit", "two");
    repo.edit("one", "src/a.rs", "by one\n");
    repo.write("src/b.rs", "by a command\n");
    assert_eq!(repo.stop("two"), None);
    assert!(repo.debt().contains(&"src/b.rs".to_string()));
    assert!(repo.status().unattributed.contains("src/b.rs"), "while both turns run, it has no author");
    assert!(repo.stop("one").expect("its own file").contains("src/a.rs"));
}

#[test]
fn what_is_documented_moves_on_while_the_rest_stays_owed() {
    let repo = Repo::new("partial");
    repo.page("a", "src/a.rs", "A.");
    repo.page("b", "src/b.rs", "B.");
    repo.event("UserPromptSubmit", "s");
    assert_eq!(repo.stop("s"), None);
    repo.event("UserPromptSubmit", "s");
    repo.edit("s", "src/a.rs", "two\n");
    repo.edit("s", "src/b.rs", "two\n");
    repo.page("a", "src/a.rs", "A, again.");
    let reason = repo.stop("s").unwrap();
    assert!(reason.contains("src/b.rs") && !reason.contains("- src/a.rs"), "{reason}");
    assert_eq!(repo.debt(), ["src/b.rs"]);
    repo.page("b", "src/b.rs", "B, again.");
    assert_eq!(repo.stop("s"), None);
    assert!(repo.debt().is_empty());
}

#[test]
fn a_deleted_file_needs_its_page_changed() {
    let repo = Repo::new("delete");
    repo.page("b", "src/b.rs", "B.");
    repo.event("UserPromptSubmit", "s");
    assert_eq!(repo.stop("s"), None);
    repo.event("UserPromptSubmit", "s");
    repo.event("PreToolUse", "s");
    fs::remove_file(repo.path.join("src/b.rs")).unwrap();
    let reason = repo.stop("s").unwrap();
    assert!(reason.contains("src/b.rs") && reason.contains("matches no file"), "{reason}");
    fs::remove_file(repo.path.join("docs/explanation/b.md")).unwrap();
    assert_eq!(repo.stop("s"), None);
}

#[test]
fn faults_that_were_there_before_do_not_hold_a_turn() {
    let repo = Repo::new("old-faults");
    repo.write("README.md", "# Old readme without a link\n");
    repo.event("UserPromptSubmit", "s");
    assert_eq!(repo.stop("s"), None);
    assert!(repo.status().faults.iter().any(|(path, _)| path == "README.md"), "shown, not demanded");
    repo.event("UserPromptSubmit", "s");
    repo.edit("s", "README.md", "# Still without a link\n");
    assert!(repo.stop("s").unwrap().contains("README.md: no link to docs/README.md"));
}

#[test]
fn a_page_written_by_hand_between_turns_pays_the_debt() {
    let repo = Repo::new("hand-page");
    repo.event("UserPromptSubmit", "s");
    repo.edit("s", "src/a.rs", "two\n");
    repo.event("SessionEnd", "s");
    assert_eq!(repo.debt(), ["src/a.rs"]);
    repo.page("a", "src/a.rs", "Written by the owner.");
    assert!(repo.status().debt.is_empty(), "the card sees it at once");
    repo.event("UserPromptSubmit", "t");
    assert_eq!(repo.stop("t"), None);
    assert!(repo.debt().is_empty());
}

#[test]
fn a_session_in_a_worktree_is_checked_there() {
    let repo = Repo::new("worktree");
    sh(&repo.path, &["add", "-A"]);
    sh(&repo.path, &["commit", "-qm", "docs"]);
    let tree = repo.path.join(".claude/worktrees/task");
    sh(&repo.path, &["worktree", "add", "-q", "-b", "task", tree.to_str().unwrap()]);
    let tree = real(&tree);
    repo.event_in(&tree, "UserPromptSubmit", "s", json!({}));
    fs::write(tree.join("src/a.rs"), "in the worktree\n").unwrap();
    let answer = repo.event_in(&tree, "Stop", "s", json!({})).expect("blocked in the worktree");
    assert!(answer["reason"].as_str().unwrap().contains("src/a.rs"));
}

#[test]
fn a_copy_without_the_settings_file_waits_for_a_pull() {
    let dir = base("pull");
    let repo = Repo { data: dir.join("data"), path: dir.join("shop") };
    init(&repo.path);
    sh(&repo.path, &["remote", "add", "origin", "https://example.com/team/shop.git"]);
    repo.on();
    sh(&repo.path, &["add", "-A"]);
    sh(&repo.path, &["commit", "-qm", "docs"]);
    let other = repo.path.parent().unwrap().join("other");
    sh(repo.path.parent().unwrap(), &["clone", "-q", repo.path.to_str().unwrap(), other.to_str().unwrap()]);
    sh(&other, &["remote", "set-url", "origin", "git@example.com:team/shop.git"]);
    sh(&other, &["checkout", "-q", "HEAD~1"]);
    let there = Repo { data: repo.data.clone(), path: real(&other) };
    assert!(there.status().waiting_pull);
    there.event("UserPromptSubmit", "s");
    there.edit("s", "src/a.rs", "before the pull\n");
    assert_eq!(there.stop("s"), None, "nothing is checked until the settings arrive");
}

#[test]
fn the_documented_state_and_the_debt_move_with_the_code() {
    let repo = Repo::new("carry");
    sh(&repo.path, &["add", "-A"]);
    sh(&repo.path, &["commit", "-qm", "docs"]);
    repo.event("UserPromptSubmit", "s");
    repo.edit("s", "src/a.rs", "owed\n");
    repo.event("SessionEnd", "s");
    let carried = carried(&repo.data, &repo.path).expect("debt goes along");
    assert_eq!(carried.debt, ["src/a.rs"]);

    // The other computer: its own data, a clone with the same uncommitted change laid down.
    let other = repo.path.parent().unwrap().join("there");
    sh(repo.path.parent().unwrap(), &["clone", "-q", repo.path.to_str().unwrap(), other.to_str().unwrap()]);
    sh(&other, &["fetch", "-q", repo.path.to_str().unwrap(), &format!("{}:refs/pult/incoming/x", carried.base)]);
    fs::write(other.join("src/a.rs"), "owed\n").unwrap();
    let there = Repo { data: repo.path.parent().unwrap().join("data-there"), path: real(&other) };
    switch_entry(&there.data, &id_of(&there.data, &there.path).unwrap(), "shop", true).unwrap();
    adopt(&there.data, &there.path, &carried).unwrap();
    there.event("UserPromptSubmit", "t");
    assert_eq!(there.debt(), ["src/a.rs"], "not absorbed as a change between turns");
    assert_eq!(there.status().debt, ["src/a.rs"]);
}

#[test]
fn the_later_switch_wins_between_computers() {
    let repo = Repo::new("merge");
    let id = id_of(&repo.data, &repo.path).unwrap();
    let mut other = Registry::default();
    other.repos.insert(id.clone(), Entry { on: false, at: now() + 10, name: "shop".into() });
    other.skips.insert(id.clone(), vec![Skip { at: 1, sub: "B".into(), files: vec!["x".into()], reason: "Formatting only, no change in behavior.".into() }]);
    write_file(&repo.data.join("shared").join(shared_file("other")), &serde_json::to_string(&other).unwrap()).unwrap();
    let all = registry(&repo.data);
    assert!(!all.is_on(&id), "switched off later on another computer");
    assert_eq!(all.skips[&id].len(), 1);
    repo.event("UserPromptSubmit", "s");
    repo.edit("s", "src/a.rs", "two\n");
    assert_eq!(repo.stop("s"), None);
}

#[test]
fn a_commit_is_checked_for_what_it_holds() {
    let repo = Repo::new("commit");
    let check = || check_staged(&repo.data, &repo.path).unwrap();
    sh(&repo.path, &["add", "-A"]);
    assert_eq!(check(), Vec::<String>::new(), "only the mode's own files");
    sh(&repo.path, &["commit", "-qm", "docs"]);
    repo.write("src/a.rs", "by hand\n");
    sh(&repo.path, &["add", "-A"]);
    assert!(check().join("\n").contains("src/a.rs — no page covers it"));
    repo.page("a", "src/a.rs", "A.");
    assert!(!check().is_empty(), "the page is written but not staged");
    sh(&repo.path, &["add", "-A"]);
    assert_eq!(check(), Vec::<String>::new());
}

#[test]
fn what_passed_in_a_session_can_be_committed_on_its_own() {
    let repo = Repo::new("settled");
    sh(&repo.path, &["add", "-A"]);
    sh(&repo.path, &["commit", "-qm", "docs"]);
    repo.event("UserPromptSubmit", "s");
    repo.edit("s", "src/a.rs", "two\n");
    repo.page("a", "src/a.rs", "A.");
    assert_eq!(repo.stop("s"), None);
    sh(&repo.path, &["add", "docs"]);
    sh(&repo.path, &["commit", "-qm", "pages first"]);
    sh(&repo.path, &["add", "src/a.rs"]);
    assert_eq!(check_staged(&repo.data, &repo.path).unwrap(), Vec::<String>::new());
}

#[test]
fn a_hook_of_ones_own_is_never_touched() {
    let repo = Repo::new("precommit");
    let hook = repo.path.join(".git/hooks/pre-commit");
    let id = id_of(&repo.data, &repo.path).unwrap();
    set_commit_check(&repo.data, &id, true, Path::new(EXE)).unwrap();
    assert!(commit_check(&repo.path));
    switch_off(&repo.data, &id, Path::new(EXE)).unwrap();
    assert!(!hook.exists(), "switching off takes Pult's hook out");
    fs::write(&hook, "#!/bin/sh\necho mine\n").unwrap();
    assert_eq!(precommit_taken(&repo.path), Some(HookTaken::Foreign));
    set_precommit(&repo.path, true, Path::new(EXE)).unwrap();
    set_precommit(&repo.path, false, Path::new(EXE)).unwrap();
    assert_eq!(fs::read_to_string(&hook).unwrap(), "#!/bin/sh\necho mine\n");
    sh(&repo.path, &["config", "core.hooksPath", ".husky"]);
    assert_eq!(precommit_taken(&repo.path), Some(HookTaken::HooksPath));
}

#[test]
fn nothing_is_switched_on_when_the_files_cannot_be_written() {
    let dir = base("nowrite");
    let path = dir.join("web");
    init(&path);
    fs::write(path.join("docs"), "a file where the folder has to be").unwrap();
    assert!(switch_on(&dir.join("data"), &path, false, Path::new(EXE)).is_err());
    assert!(!registry(&dir.join("data")).any_on());
}

#[test]
fn broken_settings_stop_the_check_and_hold_nothing() {
    let repo = Repo::new("broken");
    repo.event("UserPromptSubmit", "s");
    repo.edit("s", "src/a.rs", "two\n");
    repo.write("docs/.docs.toml", "standard = 1\nignore = [\n");
    assert_eq!(repo.stop("s"), None);
    assert_eq!(repo.status().broken, Some(Broken::Settings(SettingsError::Syntax(2))));
}

#[test]
fn every_sessions_settings_keep_what_was_there_and_add_the_hooks() {
    let repo = Repo::new("settings");
    let path = session_settings(&repo.data, r#"{"worktree":{"bgIsolation":"none"}}"#, Path::new(EXE), false).unwrap();
    let settings: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(settings["worktree"]["bgIsolation"], "none");
    assert!(settings.get("disableAllHooks").is_none());
    assert_eq!(settings["hooks"]["Stop"][0]["hooks"][0]["command"], format!("'{EXE}' docs hook"));
    assert_eq!(settings["hooks"]["PreToolUse"][0]["matcher"], "Edit|Write|MultiEdit|NotebookEdit|Bash");
    let pinned = session_settings(&repo.data, &path, Path::new(EXE), true).unwrap();
    let pinned: Value = serde_json::from_str(&fs::read_to_string(pinned).unwrap()).unwrap();
    assert_eq!(pinned["disableAllHooks"], false);
    // Hooks switched off by the repository under the mode: sessions there switch them on again.
    assert!(!needs_pin(&repo.data, &repo.path));
    repo.write(".claude/settings.json", r#"{"disableAllHooks": true}"#);
    assert!(needs_pin(&repo.data, &repo.path));
    assert!(needs_pin(&repo.data, repo.path.parent().unwrap()), "a session in the folder above too");
}

#[test]
fn nothing_is_said_where_no_repository_is_on() {
    let repo = Repo::new("none");
    switch_off(&repo.data, &id_of(&repo.data, &repo.path).unwrap(), Path::new(EXE)).unwrap();
    assert!(repo.event("SessionStart", "s").is_none());
    repo.event("UserPromptSubmit", "s");
    repo.edit("s", "src/a.rs", "two\n");
    assert_eq!(repo.stop("s"), None);
    assert!(repo.path.join("docs/.docs.toml").exists(), "docs stay as they are");
}

#[test]
fn the_setting_of_pult_0_4_0_moves_into_the_list() {
    let dir = base("migrate");
    let (data, folder) = (dir.join("data"), dir.join("platform"));
    init(&folder.join("api"));
    init(&folder.join("web"));
    fs::create_dir_all(folder.join(".pult")).unwrap();
    fs::write(folder.join(".pult/docmode.json"), r#"{"enabled": true, "repos": ["api"], "precommit": false}"#).unwrap();
    let skip = Skip { at: 5, sub: "A".into(), files: vec!["api/src/a.rs".into()], reason: "Formatting only, no change in behavior.".into() };
    fs::write(folder.join(".pult/docmode-skips.jsonl"), serde_json::to_string(&skip).unwrap() + "\n").unwrap();
    migrate(&data, std::slice::from_ref(&folder));
    let api = id_of(&data, &folder.join("api")).unwrap();
    let web = id_of(&data, &folder.join("web")).unwrap();
    let all = registry(&data);
    assert!(all.is_on(&api) && !all.is_on(&web));
    assert_eq!(skips(&data, &api), [skip]);
    assert!(!folder.join(".pult/docmode.json").exists() && folder.join(".pult/docmode.json.migrated").exists());
}

#[test]
fn a_transcript_tells_which_repositories_a_session_changed() {
    let dir = base("scan");
    let (one, two) = (dir.join("one"), dir.join("two"));
    init(&one);
    init(&two);
    let edit = |file: &Path| {
        json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Edit", "input": {"file_path": file}}]}}).to_string()
    };
    let transcript = dir.join("t.jsonl");
    let lines = [edit(&one.join("src/a.rs")), edit(&two.join("src/a.rs")), edit(&two.join("src/b.rs")), edit(Path::new("/nowhere/x.rs"))];
    fs::write(&transcript, lines.join("\n") + "\n").unwrap();
    let mut scan = Scan::default();
    scan.update(&transcript);
    assert_eq!(scan.tops(), [real(&two), real(&one)]);
    // Only what was added is read next time.
    fs::write(&transcript, format!("{}\n{}\n", lines.join("\n"), edit(&one.join("src/b.rs")))).unwrap();
    scan.update(&transcript);
    scan.update(&transcript);
    assert_eq!(scan.counts[&real(&one)], 2);
}
