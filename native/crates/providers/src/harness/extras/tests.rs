//! The extras' rules. The tests named as T3 Code's are ported from its
//! `ClaudeSkillDispatch.test.ts` and `AntigravitySkills.test.ts` (MIT, the
//! notice in the module), with their cases.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::json;

use super::*;
use crate::scratch::Scratch;

fn write_skill(dir: &Path, text: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let file = dir.join("SKILL.md");
    std::fs::write(&file, text).unwrap();
    file
}

fn text(pairs: &Pairs, key: &str) -> Option<String> {
    get(pairs, key).map(str::to_owned)
}

#[test]
fn frontmatter_reads_plain_quoted_block_and_folded_values() {
    let pairs = frontmatter(
        "---\nname: review\ndescription: >\n  Review the code\n  and run tests.\nquoted: \"a \\\"b\\\" c\"\nsingle: 'it''s'\nlist: [a, b]\nnothing:\ncomment: kept # dropped\nliteral: |\n  one\n  two\n---\nbody\n",
    )
    .unwrap();
    assert_eq!(text(&pairs, "name").as_deref(), Some("review"));
    assert_eq!(
        text(&pairs, "description").as_deref(),
        Some("Review the code and run tests.")
    );
    assert_eq!(text(&pairs, "quoted").as_deref(), Some("a \"b\" c"));
    assert_eq!(text(&pairs, "single").as_deref(), Some("it's"));
    assert_eq!(text(&pairs, "comment").as_deref(), Some("kept"));
    assert_eq!(text(&pairs, "literal").as_deref(), Some("one\ntwo"));
    assert!(pairs.contains(&("list".to_owned(), Scalar::Other)));
    assert!(pairs.contains(&("nothing".to_owned(), Scalar::Null)));
    assert_eq!(frontmatter("# no frontmatter\n"), None);
    assert_eq!(frontmatter("---\nname: open\n"), None);
    assert_eq!(frontmatter("---\nname: [unclosed\n---\n"), None);
    assert_eq!(frontmatter("---\n42\n---\n"), None);
}

#[test]
fn skill_mentions_open_on_any_currency_sign_and_never_on_money() {
    let names =
        |t: &str| -> Vec<String> { skill_mentions(t).into_iter().map(|m| m.name).collect() };
    assert_eq!(
        names("use $review then €implement"),
        ["review", "implement"]
    );
    assert_eq!(names("$a-b:c_d"), ["a-b:c_d"]);
    assert!(names("pay $20 $20k $100M $1e6 $9_99 tomorrow").is_empty());
    assert!(names("5$review $review, $-x $_x").is_empty());
    assert_eq!(names("x\t$tab\n$line"), ["tab", "line"]);
}

fn dispatch_skills(names: &[&str]) -> HashMap<String, (PathBuf, bool)> {
    names
        .iter()
        .map(|n| {
            (
                (*n).to_owned(),
                (
                    PathBuf::from(format!("/home/me/.claude/skills/{n}/SKILL.md")),
                    false,
                ),
            )
        })
        .collect()
}

fn skills() -> HashMap<String, (PathBuf, bool)> {
    dispatch_skills(&["2spec", "implement", "review", "re-release-version"])
}

fn plan(leading: Option<&str>, command: &str) -> Option<(Option<String>, String)> {
    Some((leading.map(str::to_owned), command.to_owned()))
}

#[test]
fn t3_leaves_a_prompt_without_a_known_skill_untouched() {
    assert_eq!(claude_dispatch("fix the build", &skills()), None);
    assert_eq!(claude_dispatch("echo $HOME then $unknown", &skills()), None);
}

#[test]
fn t3_keeps_the_whole_request_ahead_of_a_mid_prompt_slash_command() {
    assert_eq!(
        claude_dispatch("ok, now $implement all the tickets", &skills()),
        plan(
            Some("ok, now /implement all the tickets"),
            "/implement all the tickets"
        )
    );
}

#[test]
fn t3_keeps_a_mention_that_opens_the_prompt_as_a_single_command_block() {
    assert_eq!(
        claude_dispatch("$review\nfocus on auth", &skills()),
        plan(None, "/review\nfocus on auth")
    );
}

#[test]
fn t3_dispatches_the_last_mention_and_rewrites_earlier_ones_inline() {
    assert_eq!(
        claude_dispatch("$review the diff, then $implement the fixes", &skills()),
        plan(
            Some("/review the diff, then /implement the fixes"),
            "/implement the fixes"
        )
    );
}

#[test]
fn t3_dispatches_currency_prefixed_mentions_and_preserves_their_source_boundaries() {
    for symbol in ["€", "£", "¥", "₹", "₩", "₿", "𑿝"] {
        assert_eq!(
            claude_dispatch(
                &format!("{symbol}review the diff, then {symbol}implement the fixes"),
                &skills()
            ),
            plan(
                Some("/review the diff, then /implement the fixes"),
                "/implement the fixes"
            ),
            "{symbol}"
        );
        assert_eq!(
            claude_dispatch(&format!("{symbol}2spec for this"), &skills()),
            plan(None, "/2spec for this")
        );
        assert_eq!(
            claude_dispatch(&format!("5{symbol}review {symbol}unknown"), &skills()),
            None
        );
    }
}

#[test]
fn t3_ignores_currency_amounts_and_compact_monetary_expressions() {
    let with_currency = dispatch_skills(&[
        "2spec",
        "implement",
        "review",
        "re-release-version",
        "20",
        "20k",
        "100M",
        "1e6",
    ]);
    for symbol in ["$", "€", "£", "¥", "₹", "₩", "₿", "𑿝"] {
        assert_eq!(
            claude_dispatch(
                &format!("pay {symbol}20 {symbol}20k {symbol}100M {symbol}1e6 tomorrow"),
                &with_currency
            ),
            None
        );
    }
}

#[test]
fn t3_bounds_notes_for_repeated_user_only_skills_and_leaves_the_native_dispatch_unannotated() {
    let path = |n: &str| PathBuf::from(format!("/home/me/.claude/skills/{n}/SKILL.md"));
    let skills: HashMap<String, (PathBuf, bool)> = [
        ("interrogate".to_owned(), (path("interrogate"), true)),
        ("implement".to_owned(), (path("implement"), true)),
    ]
    .into();
    assert_eq!(
        claude_dispatch(
            "$interrogate then $interrogate then $implement and $implement the fixes",
            &skills
        ),
        plan(
            Some(
                "/interrogate [The user invoked this skill. Follow the instructions at: /home/me/.claude/skills/interrogate/SKILL.md] then /interrogate then /implement and /implement the fixes"
            ),
            "/implement the fixes"
        )
    );
}

#[test]
fn a_leading_command_is_a_name_then_whitespace_and_never_a_path() {
    assert_eq!(leading_command("/plan build a tower"), Some("plan"));
    assert_eq!(
        leading_command("/frontend:component x"),
        Some("frontend:component")
    );
    assert_eq!(leading_command("/clear"), Some("clear"));
    assert_eq!(leading_command("/tmp/build.sh"), None);
    assert_eq!(leading_command("/etc/hosts"), None);
    assert_eq!(leading_command("Use /review"), None);
    assert_eq!(leading_command("/ x"), None);
    assert_eq!(leading_command("/-x"), None);
}

#[test]
fn a_command_mcbench_never_runs_is_refused_with_its_sentence() {
    // Claude's are guarded, not refused (`claude_blocks`).
    assert_eq!(refused_command("claude-code", "/clear"), None);
    assert_eq!(
        refused_command("antigravity", "/logout"),
        Some("/logout is one of the Antigravity CLI's own commands, which mcbench does not run in a chat".to_owned())
    );
    assert_eq!(refused_command("antigravity", "/plan a tower"), None);
    assert_eq!(refused_command("codex-cli", "/clear"), None);
    assert_eq!(refused_command("antigravity", "clear the area"), None);
}

#[test]
fn claude_gets_a_command_or_a_skill_as_its_last_text_block() {
    let sections = |s: &[&str]| -> Vec<String> { s.iter().map(|t| (*t).to_owned()).collect() };
    let skills = skills();
    let listed: HashSet<String> = ["my-command".to_owned()].into();
    let blocks = |s: &[&str]| claude_blocks(&sections(s), &skills, &listed);
    // One block, as before, for a plain request.
    assert_eq!(
        blocks(&["Note.", "Build a tower."]),
        ["Note.\n\nBuild a tower."]
    );
    // A listed command: its own last block, after the notes.
    assert_eq!(
        blocks(&["Note.", "/my-command a tower"]),
        ["Note.", "/my-command a tower"]
    );
    assert_eq!(blocks(&["/my-command a tower"]), ["/my-command a tower"]);
    // A skill: the dispatch, the notes before its first text.
    assert_eq!(
        blocks(&["Note.", "now $review the house"]),
        ["Note.\n\nnow /review the house", "/review the house"]
    );
    assert_eq!(blocks(&["$review the house"]), ["/review the house"]);
}

#[test]
fn a_leading_slash_that_is_no_listed_command_reaches_claude_as_text() {
    let sections = |s: &[&str]| -> Vec<String> { s.iter().map(|t| (*t).to_owned()).collect() };
    let listed: HashSet<String> = ["my-command".to_owned()].into();
    let blocks = |s: &[&str]| claude_blocks(&sections(s), &skills(), &listed);
    for typed in [
        "/build a house",
        "/clear",
        "  /loop 5m",
        "/tmp/build.sh is mine",
    ] {
        let got = blocks(&[typed]);
        assert_eq!(got, [format!("\u{200b}{typed}")], "{typed}");
        // Claude Code's own test: the last text block, trimmed, is no command.
        assert!(!got.last().unwrap().trim().starts_with('/'), "{typed}");
    }
    // After notes the block starts with them, and needs no guard.
    assert_eq!(
        blocks(&["Note.", "/build a house"]),
        ["Note.\n\n/build a house"]
    );
    assert_eq!(blocks(&["Build /here"]), ["Build /here"]);
}

#[test]
fn agy_reads_a_command_at_the_start_of_its_prompt_text() {
    let sections = |s: &[&str]| -> Vec<String> { s.iter().map(|t| (*t).to_owned()).collect() };
    assert_eq!(
        agy_text(&sections(&["Note.", "/plan a tower"])),
        "/plan a tower\n\nNote."
    );
    assert_eq!(
        agy_text(&sections(&["Note.", "a $skill tower"])),
        "Note.\n\na $skill tower"
    );
    assert_eq!(agy_text(&sections(&["/plan a tower"])), "/plan a tower");
}

#[test]
fn claudes_list_is_its_initialize_answer_less_built_ins_and_tool_skills() {
    let listed = vec![
        json!({ "name": "clear", "description": "Clear the conversation" }),
        json!({ "name": "compact", "description": "Compact", "argumentHint": "<instructions>" }),
        json!({ "name": "my-command", "description": "Mine", "argumentHint": "<what>" }),
        json!({ "name": "dataviz", "description": "Bundled" }),
        json!({ "name": "simplify", "description": "Needs tools" }),
        json!({ "name": "loop", "description": "Needs tools" }),
        json!({ "name": "my-command", "description": "A second" }),
        json!({ "name": " " }),
    ];
    assert_eq!(
        claude_extras(&listed),
        [
            CliCommand {
                name: "my-command".into(),
                description: Some("Mine".into()),
                argument_hint: Some("<what>".into())
            },
            CliCommand {
                name: "dataviz".into(),
                description: Some("Bundled".into()),
                argument_hint: None
            },
        ]
    );
}

#[test]
fn codexs_skills_are_the_persons_its_bundled_less_two_and_the_workspaces() {
    let root = Scratch::new("extras-codex");
    let codex_home = root.join("codex");
    let home = root.join("home");
    write_skill(
        &codex_home.join("skills/castle"),
        "---\nname: castle\ndescription: Builds.\n---\n",
    );
    write_skill(
        &codex_home.join("skills/.system/imagegen"),
        "---\nname: imagegen\ndescription: Never the person's.\n---\n",
    );
    write_skill(
        &home.join(".agents/skills/castle"),
        "---\nname: castle-again\ndescription: Same folder.\n---\n",
    );
    write_skill(
        &home.join(".agents/skills/tower"),
        "---\nname: tower\ndescription: Towers.\n---\n",
    );
    write_skill(
        &home.join(".agents/skills/nameless"),
        "---\ndescription: No name.\n---\n",
    );
    let person = codex_person_skills(&codex_home, &home).unwrap();
    assert_eq!(
        person
            .iter()
            .map(|s| (s.name.as_str(), s.folder().to_path_buf()))
            .collect::<Vec<_>>(),
        [
            ("castle", codex_home.join("skills/castle")),
            ("tower", home.join(".agents/skills/tower")),
        ]
    );
    let system = root.join("chat/codex-home/skills/.system");
    for name in [
        "imagegen",
        "openai-docs",
        "skill-creator",
        "skill-installer",
    ] {
        write_skill(
            &system.join(name),
            &format!("---\nname: {name}\ndescription: {name}.\n---\n"),
        );
    }
    let workspace = root.join("chat/workspace");
    write_skill(
        &workspace.join(".agents/skills/wall"),
        "---\nname: wall\ndescription: Walls.\n---\n",
    );
    let skills = codex_skills(&person, Some(&system), Some(&workspace)).unwrap();
    assert_eq!(
        skills
            .iter()
            .map(|s| (s.name.as_str(), s.source))
            .collect::<Vec<_>>(),
        [
            ("castle", SkillSource::Personal),
            ("imagegen", SkillSource::System),
            ("openai-docs", SkillSource::System),
            ("tower", SkillSource::Personal),
            ("wall", SkillSource::Project),
        ]
    );
}

#[test]
fn agys_commands_are_only_the_kept_ones_and_none_that_is_a_skill() {
    let listed = vec![
        json!({ "name": "plan", "description": "Plan first", "input": { "hint": "<goal>" } }),
        json!({ "name": "logout", "description": "Sign out" }),
        json!({ "name": "swarm", "description": "Workers" }),
        json!({ "name": "something-new", "description": "Unknown" }),
        json!({ "name": "learn", "description": "A skill too" }),
    ];
    let skills = [CliSkill {
        name: "learn".into(),
        description: None,
        source: SkillSource::Personal,
    }];
    assert_eq!(
        agy_commands(&listed, &skills),
        [
            CliCommand {
                name: "plan".into(),
                description: Some("Plan first".into()),
                argument_hint: Some("<goal>".into())
            },
            CliCommand {
                name: "swarm".into(),
                description: Some("Workers".into()),
                argument_hint: None
            },
        ]
    );
}

/// T3 Code's workspace: `cwd`, the user's home, and the profile (agy's
/// `GEMINI_HOME`), which in mcbench is the home's `.gemini`.
struct Agy {
    _root: Scratch,
    home: PathBuf,
    cwd: PathBuf,
}

fn agy_workspace(name: &str) -> Agy {
    let root = Scratch::new(name);
    Agy {
        home: root.join("home"),
        cwd: root.join("workspace"),
        _root: root,
    }
}

fn names_and_sources(skills: &[CliSkill]) -> Vec<(String, SkillSource)> {
    skills.iter().map(|s| (s.name.clone(), s.source)).collect()
}

#[test]
fn t3_reads_skill_names_descriptions_and_paths_from_the_current_native_roots() {
    let agy = agy_workspace("extras-agy-roots");
    let roots = [
        (
            agy.home.join(".gemini/config/skills"),
            SkillSource::Personal,
        ),
        (agy.cwd.join(".gemini/skills"), SkillSource::Project),
        (
            agy.home.join(".gemini/antigravity-cli/skills"),
            SkillSource::Personal,
        ),
        (agy.cwd.join(".agents/skills"), SkillSource::Project),
    ];
    let mut expected = Vec::new();
    for (index, (dir, source)) in roots.iter().enumerate() {
        let name = if index == 0 {
            "2026".to_owned()
        } else {
            format!("review-{index}")
        };
        let description = if index == 1 {
            "1.0".to_owned()
        } else {
            format!("Review changes in root {index}.")
        };
        write_skill(
            &dir.join(&name),
            &format!("---\nname: {name}\ndescription: {description}\n---\n# Review\n"),
        );
        expected.push(CliSkill {
            name,
            description: Some(description),
            source: *source,
        });
    }
    expected.sort_by(|a, b| a.name.cmp(&b.name));
    assert_eq!(agy_skills(&agy.home, Some(&agy.cwd)).unwrap(), expected);
}

#[test]
fn t3_reads_skills_from_enabled_plugins_in_the_instances_antigravity_profile() {
    let agy = agy_workspace("extras-agy-plugins");
    let plugins = agy.home.join(".gemini/config/plugins");
    for plugin in ["demo", "off"] {
        write_skill(
            &plugins
                .join(plugin)
                .join("skills")
                .join(format!("{plugin}-skill")),
            &format!("---\nname: {plugin}-skill\ndescription: From {plugin}.\n---\n"),
        );
    }
    std::fs::write(
        agy.home.join(".gemini/config/config.json"),
        json!({ "plugins": { "off": { "enabled": false } } }).to_string(),
    )
    .unwrap();
    std::fs::write(plugins.join(".DS_Store"), "x").unwrap();
    assert_eq!(
        names_and_sources(&agy_skills(&agy.home, Some(&agy.cwd)).unwrap()),
        [("demo-skill".to_owned(), SkillSource::App)]
    );
}

#[test]
fn t3_uses_native_root_order_for_duplicate_names() {
    let agy = agy_workspace("extras-agy-order");
    let roots = [
        agy.home.join(".gemini/config/skills"),
        agy.cwd.join(".gemini/skills"),
        agy.home.join(".gemini/antigravity-cli/skills"),
        agy.cwd.join(".agents/skills"),
        agy.cwd.join(".agent/skills"),
    ];
    for (index, root) in roots.iter().enumerate() {
        write_skill(
            &root.join(format!("copy-{index}")),
            &format!("---\nname: review\ndescription: Copy {index}.\n---\n"),
        );
    }
    for (index, root) in roots.iter().enumerate() {
        let skills = agy_skills(&agy.home, Some(&agy.cwd)).unwrap();
        assert_eq!(skills.len(), 1);
        assert_eq!(
            skills[0].description.as_deref(),
            Some(format!("Copy {index}.").as_str())
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn t3_keeps_child_skills_visible_under_a_project_root_skill_md() {
    let agy = agy_workspace("extras-agy-children");
    let agents = agy.cwd.join(".agents/skills");
    let legacy = agy.cwd.join(".agent/skills");
    write_skill(&agents, "---\nname: root-skill\n---\n");
    write_skill(&legacy, "---\nname: legacy-root-skill\n---\n");
    write_skill(&agents.join("child"), "---\nname: child-skill\n---\n");
    write_skill(
        &legacy.join("child"),
        "---\nname: legacy-child-skill\n---\n",
    );
    assert_eq!(
        names_and_sources(&agy_skills(&agy.home, Some(&agy.cwd)).unwrap()),
        [
            ("child-skill".to_owned(), SkillSource::Project),
            ("legacy-child-skill".to_owned(), SkillSource::Project),
        ]
    );
}

#[test]
fn t3_uses_the_filename_when_valid_frontmatter_has_no_name() {
    let agy = agy_workspace("extras-agy-filename");
    let file = write_skill(
        &agy.cwd.join(".agents/skills/not-the-name"),
        "---\n---\n# Skill body\n",
    );
    let names = || -> Vec<String> {
        agy_skills(&agy.home, Some(&agy.cwd))
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect()
    };
    assert_eq!(names(), ["SKILL"]);
    let lower = file.with_file_name("skill.md");
    std::fs::rename(&file, &lower).unwrap();
    assert_eq!(names(), ["skill"]);
    std::fs::rename(&lower, file.with_file_name("SKILL.MD")).unwrap();
    assert!(names().is_empty());
}

#[test]
fn t3_accepts_native_metadata_delimiters_after_leading_text() {
    let agy = agy_workspace("extras-agy-leading");
    write_skill(
        &agy.cwd.join(".agents/skills/review"),
        "Leading text.---\nname: review\ndescription: null\n---Skill body.",
    );
    assert_eq!(
        agy_skills(&agy.home, Some(&agy.cwd)).unwrap(),
        [CliSkill {
            name: "review".into(),
            description: None,
            source: SkillSource::Project
        }]
    );
}

#[test]
fn t3_ignores_invalid_files_and_deeper_directories_but_keeps_native_hidden_skills() {
    let agy = agy_workspace("extras-agy-invalid");
    let root = agy.cwd.join(".agents/skills");
    for (name, text) in [
        ("plain", "# Missing frontmatter\n"),
        ("broken", "---\nname: [unclosed\n---\n"),
        ("scalar", "---\n42\n---\n"),
        ("wrong-type", "---\nname: invalid\ndescription: {}\n---\n"),
        ("blank-name", "---\nname: \" \"\n---\n"),
    ] {
        write_skill(&root.join(name), text);
    }
    write_skill(&root.join("nested/deep"), "---\nname: too-deep\n---\n");
    write_skill(
        &agy.cwd.join(".claude/skills/wrong-provider"),
        "---\nname: wrong-provider\n---\n",
    );
    std::fs::create_dir_all(root.join(".not-a-skill")).unwrap();
    std::fs::write(root.join("README.md"), "Not a skill.").unwrap();
    std::fs::write(root.join("SKILL.MD"), "---\nname: uppercase\n---\n").unwrap();
    write_skill(
        &root.join(".native-hidden-skill"),
        "---\nname: native-name\ndescription: >\n  Review the code\n  and run tests.\n---\n",
    );
    assert_eq!(
        agy_skills(&agy.home, Some(&agy.cwd)).unwrap(),
        [CliSkill {
            name: "native-name".into(),
            description: Some("Review the code and run tests.".into()),
            source: SkillSource::Project
        }]
    );
}

#[test]
fn agys_skills_json_entries_are_read_with_their_filters() {
    let agy = agy_workspace("extras-agy-config");
    let shared = agy.cwd.join("shared");
    for name in ["keep", "drop"] {
        write_skill(&shared.join(name), &format!("---\nname: {name}\n---\n"));
    }
    std::fs::create_dir_all(agy.cwd.join(".agents")).unwrap();
    std::fs::write(
        agy.cwd.join(".agents/skills.json"),
        json!({ "entries": [{ "path": "shared/keep/SKILL.md" }, { "path": "shared/drop/SKILL.md", "exclude": ["drop"] }] }).to_string(),
    )
    .unwrap();
    assert_eq!(
        names_and_sources(&agy_skills(&agy.home, Some(&agy.cwd)).unwrap()),
        [("keep".to_owned(), SkillSource::Project)]
    );
}

#[tokio::test]
async fn a_turn_whose_list_differs_from_the_last_read_wakes_the_watch() {
    let watch = std::sync::Arc::new(ExtrasWatch::default());
    // Before any read, nothing is compared.
    watch.reported(vec!["a".into()]);
    watch.read(vec!["b".into(), "a".into()]);
    watch.reported(vec!["a".into(), "b".into()]);
    let waited = tokio::time::timeout(Duration::from_millis(50), watch.changed()).await;
    assert!(waited.is_err(), "the same list woke the watch");
    watch.reported(vec!["a".into(), "c".into()]);
    tokio::time::timeout(Duration::from_secs(5), watch.changed())
        .await
        .expect("a changed list wakes the watch");
}
