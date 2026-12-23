//! An assistant cannot start Zerzura, remove it or hand its files to another program.
#![cfg(unix)]

mod common;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use common::Setup;
use serde_json::{Value, json};
use zerzura_core::fake::{Event, rect, window};
use zerzura_core::presence::Answer;
use zerzura_core::program::sample;

/// A folder that is not Zerzura's. The one of the test is.
struct Elsewhere(PathBuf);

impl Elsewhere {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("zerzura-own-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }
}

impl Drop for Elsewhere {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn stays_closed(setup: &Setup, session: &str, args: Value) {
    let (done, asked) = (setup.actions().len(), setup.user.questions().len());
    let text = setup.refused(session, "desktop_launch", args.clone());
    assert!(text.starts_with("DENIED") && text.contains("Zerzura itself") && text.contains("Nothing was started"), "{args}: {text}");
    let mut step = args.clone();
    step["tool"] = "desktop_launch".into();
    let text = setup.call(session, "desktop_batch", json!({ "steps": [step] })).text;
    assert!(text.contains("Zerzura itself"), "{args}: {text}");
    assert_eq!((setup.actions().len(), setup.user.questions().len()), (done, asked), "{args}: nothing is started and nobody is asked");
}

#[test]
fn zerzura_and_its_files_are_not_started_in_any_mode() {
    for (name, setup) in [("bypass", Setup::new()), ("safe", Setup::safe())] {
        let session = setup.open();
        let program = std::env::current_exe().unwrap();
        let elsewhere = Elsewhere::new(name);
        let folder = &elsewhere.0;
        let (hard, soft) = (folder.join("harmless.exe"), folder.join("link"));
        // The program of the test is not Zerzura by its contents, but these are, whatever they are called.
        let (copy, inside) = (folder.join("tool.exe"), folder.join("My Files"));
        fs::create_dir_all(&inside).unwrap();
        fs::write(&copy, sample(true)).unwrap();
        fs::write(inside.join("Tool.EXE"), sample(true)).unwrap();
        symlink(&copy, folder.join("shortcut")).unwrap();
        // The disk of the program may be another one, where a second name is not possible.
        let _ = fs::hard_link(&program, &hard);
        symlink(&program, &soft).unwrap();
        symlink(setup.dir.join("token"), folder.join("notes")).unwrap();

        let mut apps =
            vec![program.clone(), soft.clone(), setup.dir.join("config.json"), folder.join("notes"), setup.dir.join("missing.txt")];
        apps.extend(hard.exists().then_some(hard));
        apps.extend([copy.clone(), folder.join("tool"), folder.join("shortcut"), inside.join("Tool.EXE")]);
        for app in apps {
            stays_closed(&setup, &session, json!({ "app": app }));
        }
        for app in [
            "zerzura",
            "Zerzura.exe",
            " zerzura ",
            "zerzura.exe.",
            r"C:\Downloads\zerzura.exe",
            "/downloads/zerzura (1).exe",
            "zerzura-3.1.0",
        ] {
            stays_closed(&setup, &session, json!({ "app": app }));
        }

        let config = setup.dir.join("config.json").display().to_string();
        for arg in [
            config.clone(),
            format!("--config={config}"),
            format!("-File {config}"),
            format!("/c \"{config}\" uninstall"),
            format!("/select,{config}"),
            program.display().to_string(),
        ] {
            stays_closed(&setup, &session, json!({ "app": "editor", "args": ["-x", arg] }));
        }
        stays_closed(
            &setup,
            &session,
            json!({ "app": "editor", "args": [format!("../{}/token", setup.dir.file_name().unwrap().display())], "cwd": folder }),
        );
        let shown = |path: &std::path::Path| path.display().to_string();
        for arg in [
            shown(&copy),
            shown(&folder.join("tool")),
            "tool.exe".into(),
            "tool".into(),
            "/c tool keep".into(),
            "C:tool.exe".into(),
            format!("/c \"{}\" mode", shown(&inside.join("Tool.EXE"))),
            format!("file://{}", shown(&copy)),
            format!("file://{}", shown(&setup.dir.join("token")).replace('t', "%74")),
            format!("FILE://localhost{}", shown(&setup.dir.join("token"))),
        ] {
            stays_closed(&setup, &session, json!({ "app": "editor", "args": [arg], "cwd": folder }));
        }
        stays_closed(&setup, &session, json!({ "app": "editor", "cwd": setup.dir }));
        stays_closed(&setup, &session, json!({ "app": "editor", "args": ["--file=notes"], "cwd": folder }));
    }
}

#[test]
fn other_programs_and_files_open_as_always() {
    let setup = Setup::new();
    let session = setup.open();
    let elsewhere = Elsewhere::new("open");
    let folder = &elsewhere.0;
    let letter = folder.join("letter.txt");
    fs::write(&letter, "x").unwrap();
    let program = folder.join("other.exe");
    fs::write(&program, sample(false)).unwrap();
    setup.desktop.change(|d| {
        d.reaction = Some(Box::new(|d, event| {
            if matches!(event, Event::Launch(_)) {
                d.windows.push(window(10 + d.windows.len() as u64, "editor.exe", "New", rect(1000, 0, 200, 200)));
            }
        }));
    });
    for args in [
        json!({ "app": letter }),
        json!({ "app": program }),
        json!({ "app": "editor", "args": [program, "100%", "%nothing%", "C:", "file:"], "cwd": folder }),
        json!({ "app": folder }),
        json!({ "app": folder.parent() }),
        json!({ "app": "editor", "args": [letter, "--find=zerzura", "https://example.com/zerzura/token"], "cwd": folder }),
        json!({ "app": "/work/zerzura" }),
        json!({ "app": "zerzura notes.txt" }),
        json!({ "app": "https://example.com/zerzura" }),
    ] {
        setup.done(&session, "desktop_launch", args);
    }
}

#[test]
fn typing_it_or_opening_it_elsewhere_is_asked_about() {
    let setup = Setup::safe();
    let session = setup.open();
    setup.user.answer(Answer::Closed);
    let text = setup.refused(&session, "desktop_launch", json!({ "app": "editor", "args": ["zerzura"] }));
    assert!(text.contains("did not allow"), "{text}");
    assert_eq!(setup.user.questions().len(), 1);
}
