//! Language servers for workbench documents, against the fake server in
//! `lsp_server.py`.
#![cfg(unix)]
use bedtime_code::{
    CodePlugin, EditorPanel,
    lsp::{
        DocumentServer, Intelligence, LanguageQuery, LanguageServer, LanguageServers, QueryKind,
        ReferencesPanel, ServerConfig, ServerStatus, choose_code_action, completion_context,
        find_references_at, format_document, go_to_definition, offered_code_actions,
        query_is_current, rename_symbol, request_code_actions, request_query, take_query_answers,
    },
};
use bedtime_document::{BufferEdit, TextBuffer};
use bedtime_workbench::{
    BedtimeWorldExt, DocumentReference, EditOptions, PathOptions, Root, WorkbenchCorePlugins,
};
use bevy::prelude::*;
use std::{path::PathBuf, time::Duration};

fn until(app: &mut App, what: &str, mut done: impl FnMut(&mut World) -> bool) {
    for _ in 0..2000 {
        app.update();
        if done(app.world_mut()) {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("never: {what}");
}

fn server(world: &World, panel: Entity) -> Option<&DocumentServer> {
    let document = world.get::<DocumentReference>(panel)?.document();
    world.get::<DocumentServer>(document.entity())
}

/// A workbench whose root holds `main.rs` and `target.rs`, served by the fake
/// server's `scenario`, with `main.rs` open in an editor.
fn host(name: &str, scenario: &str) -> (App, PathBuf, Entity) {
    let root = std::env::temp_dir().join(format!("bedtime-code-lsp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let root = bedtime_filesystem::canonicalize(&root).unwrap();
    std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(root.join("target.rs"), "fn target() {}\n").unwrap();

    let mut app = App::new();
    app.add_plugins((WorkbenchCorePlugins, CodePlugin))
        .insert_resource(Root(root.clone()))
        .insert_resource(LanguageServers(
            [(
                "rust".to_owned(),
                ServerConfig {
                    program: "python3".into(),
                    arguments: vec![
                        format!("{}/tests/lsp_server.py", env!("CARGO_MANIFEST_DIR")),
                        scenario.into(),
                        root.join("transcript.jsonl").to_string_lossy().into(),
                    ],
                    ..default()
                },
            )]
            .into(),
        ));
    let world = app.world_mut();
    let layout = world.bedtime_mut().layouts_mut().create("Test").unwrap();
    world.bedtime_mut().layouts_mut().activate(layout).unwrap();
    let panel = world
        .bedtime_mut()
        .open_path(&root.join("main.rs"), PathOptions::default())
        .unwrap();
    (app, root, panel)
}

fn text(world: &World, panel: Entity) -> String {
    let document = world.get::<DocumentReference>(panel).unwrap().document();
    let workbench = world.bedtime();
    let handle = workbench.cast_document::<TextBuffer>(document).unwrap();
    workbench.read_document(handle).unwrap().to_string()
}

#[test]
fn shown_files_sync_get_diagnostics_and_go_to_definitions() {
    let (mut app, root, panel) = host("sync", "cross-file");

    // Opened: the server reports a diagnostic for the first revision.
    until(&mut app, "a diagnostic", |world| {
        server(world, panel)
            .and_then(|server| server.diagnostics.as_ref())
            .is_some_and(|report| report.items().len() == 1)
    });
    let connection = server(app.world(), panel).unwrap();
    let status = app
        .world()
        .get::<LanguageServer>(connection.server)
        .unwrap()
        .status();
    assert_eq!(status, ServerStatus::Ready);

    // An edit is sent; the server clears its diagnostics.
    let world = app.world_mut();
    let document = world.get::<DocumentReference>(panel).unwrap().document();
    let handle = world
        .bedtime()
        .cast_document::<TextBuffer>(document)
        .unwrap();
    world
        .bedtime_mut()
        .edit_document(
            handle,
            0,
            BufferEdit::new(0..0, "// x\n"),
            EditOptions::new("Typing"),
        )
        .unwrap();
    until(&mut app, "diagnostics cleared", |world| {
        server(world, panel)
            .and_then(|server| server.diagnostics.as_ref())
            .is_some_and(|report| report.items().is_empty())
    });

    // Hover and completion answer for the current revision. (This fixture's
    // first hover is empty.)
    let ask = |app: &mut App, query: LanguageQuery| {
        let kind = query.kind();
        let origin = request_query(app.world_mut(), panel, query).unwrap();
        let mut answer = None;
        until(app, "an answer", |world| {
            answer = take_query_answers(world)
                .into_iter()
                .find(|answer| answer.origin == origin && answer.kind == kind)
                .map(|answer| answer.result.unwrap());
            answer.is_some()
        });
        answer.unwrap()
    };
    ask(&mut app, LanguageQuery::Hover { byte: 6 });
    let Intelligence::Hover(Some(hover)) = ask(&mut app, LanguageQuery::Hover { byte: 6 }) else {
        panic!("no hover");
    };
    assert!(hover.contents.text.contains("fn first()"));
    let completion = LanguageQuery::Completion {
        byte: 5,
        context: completion_context(None, false),
    };
    let Intelligence::Completion(list) = ask(&mut app, completion) else {
        panic!("no completions");
    };
    assert_eq!(list.items[0].label, "first");
    // A newer query of the same kind replaces an older one.
    let older = request_query(app.world_mut(), panel, LanguageQuery::Hover { byte: 6 }).unwrap();
    request_query(app.world_mut(), panel, LanguageQuery::Hover { byte: 7 }).unwrap();
    assert!(!query_is_current(app.world(), &older, QueryKind::Hover));

    // The definition is in another file: it opens.
    go_to_definition(app.world_mut(), panel, 0).unwrap();
    let target: PathBuf = root.join("target.rs");
    until(&mut app, "the definition opens", |world| {
        let editors: Vec<Entity> = world
            .query_filtered::<Entity, With<EditorPanel>>()
            .iter(world)
            .collect();
        editors
            .into_iter()
            .any(|panel| world.bedtime().holder_file(panel).as_deref() == Some(target.as_path()))
    });

    // Closed (and saved, so nothing unsaved keeps it): the document leaves
    // the server.
    app.world_mut()
        .bedtime_mut()
        .save_document(document)
        .unwrap();
    until(&mut app, "saved", |world| {
        world
            .bedtime()
            .inspect_document(document)
            .is_ok_and(|info| !info.dirty)
    });
    app.world_mut()
        .bedtime_mut()
        .layouts_mut()
        .close_panel(panel)
        .unwrap();
    until(&mut app, "the document is closed", |world| {
        world.get::<DocumentServer>(document.entity()).is_none()
    });
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn code_actions_rename_references_and_formatting_change_code() {
    let (mut app, root, panel) = host("edits", "basic");
    until(&mut app, "the server is ready", |world| {
        server(world, panel).is_some_and(|server| server.diagnostics.is_some())
    });

    // Rename: the open document changes (unsaved), the other file on disk.
    rename_symbol(app.world_mut(), panel, 3, "start".into()).unwrap();
    until(&mut app, "renamed", |world| {
        text(world, panel) == "fn start() {}\n"
    });
    assert_eq!(
        std::fs::read_to_string(root.join("target.rs")).unwrap(),
        "fn start() {}\n"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("main.rs")).unwrap(),
        "fn main() {}\n"
    );

    // Formatting edits the document.
    format_document(app.world_mut(), panel).unwrap();
    until(&mut app, "formatted", |world| {
        text(world, panel).starts_with("// formatted\n")
    });

    // Code actions: one to resolve, one that runs a command (whose edit the
    // server sends back), one that can't be used here.
    let offered = |app: &mut App| {
        request_code_actions(app.world_mut(), panel, 0..0).unwrap();
        until(app, "code actions", |world| {
            offered_code_actions(world, panel).is_some()
        });
    };
    offered(&mut app);
    let titles: Vec<String> = offered_code_actions(app.world(), panel)
        .unwrap()
        .iter()
        .map(|action| action.title.clone())
        .collect();
    assert_eq!(
        titles,
        ["Add a comment", "Run the fixture command", "Not here"]
    );
    choose_code_action(app.world_mut(), panel, 0);
    until(&mut app, "resolved and applied", |world| {
        text(world, panel).starts_with("// fixed\n")
    });
    offered(&mut app);
    choose_code_action(app.world_mut(), panel, 1);
    until(&mut app, "the command's edit", |world| {
        text(world, panel).starts_with("// command\n")
    });
    offered(&mut app);
    let before = text(app.world(), panel);
    choose_code_action(app.world_mut(), panel, 2);
    app.update();
    assert_eq!(text(app.world(), panel), before);

    // References open in a panel.
    find_references_at(app.world_mut(), panel, 0).unwrap();
    until(&mut app, "references", |world| {
        world.query::<&ReferencesPanel>().iter(world).count() == 1
    });
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn saves_asked_for_format_and_tidy_but_programmatic_saves_dont() {
    use bedtime_code::EditorDefaults;
    use bedtime_workbench::{
        ActionId, ActionRequest, ActionRequests, InvocationContext, SaveDocument,
    };
    let (mut app, root, panel) = host("save", "cross-file");
    until(&mut app, "a ready server", |world| {
        server(world, panel)
            .and_then(|server| server.diagnostics.as_ref())
            .is_some()
    });
    {
        let mut defaults = app.world_mut().resource_mut::<EditorDefaults>();
        defaults.format_on_save = true;
        defaults.trim_trailing_whitespace = true;
        defaults.insert_final_newline = true;
    }
    let edit = |app: &mut App, edit: BufferEdit| {
        let world = app.world_mut();
        let document = world.get::<DocumentReference>(panel).unwrap().document();
        let workbench = world.bedtime();
        let handle = workbench.cast_document::<TextBuffer>(document).unwrap();
        let revision = workbench.inspect_document(document).unwrap().revision;
        world
            .bedtime_mut()
            .edit_document(handle, revision, edit, EditOptions::new("Typing"))
            .unwrap();
        document
    };
    let on_disk = || std::fs::read_to_string(root.join("main.rs")).unwrap();

    // Save, right after typing: formatted (once the server has the text),
    // trimmed, ended with a newline, then written.
    edit(&mut app, BufferEdit::new(12..13, "   "));
    app.world_mut()
        .resource_mut::<ActionRequests>()
        .submit(ActionRequest {
            action: ActionId::of::<SaveDocument>(),
            context: InvocationContext::Entity(panel),
            source: None,
        });
    until(&mut app, "a formatted, tidied save", |_| {
        on_disk() == "// formatted\nfn main() {}\n"
    });
    assert_eq!(text(app.world(), panel), "// formatted\nfn main() {}\n");

    // A save nobody asked for (autosave, closing) writes the text as it is.
    // (The file is written before the document hears its save finished.)
    until(&mut app, "the save to finish", |world| {
        let document = world.get::<DocumentReference>(panel).unwrap().document();
        !world.bedtime().inspect_document(document).unwrap().saving
    });
    let document = edit(&mut app, BufferEdit::new(26..26, "x  "));
    app.world_mut()
        .bedtime_mut()
        .save_document(document)
        .unwrap();
    until(&mut app, "a plain save", |_| {
        on_disk() == "// formatted\nfn main() {}\nx  "
    });
}
