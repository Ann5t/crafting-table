#![cfg(not(target_os = "android"))]

use crafting_table_app::{
    Action, ConversationTransfer, Entry, MainWindow, NameDialog, Pane, SearchItem, SettingsTab,
};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Key, Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{
    ComponentHandle, DataTransfer, LogicalPosition, ModelRc, PhysicalSize, SharedString, VecModel,
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::Duration,
};

struct TestPlatform(Rc<MinimalSoftwareWindow>, Rc<Cell<Duration>>);

impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }

    fn duration_since_start(&self) -> Duration {
        self.1.get()
    }
}

fn model(entries: Vec<Entry>) -> ModelRc<Entry> {
    Rc::new(VecModel::from(entries)).into()
}

#[test]
fn long_model_settings_choices_use_the_available_row_width() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), Rc::default()))).unwrap();
    let ui = MainWindow::new().unwrap();
    ui.set_use_window_insets(true);
    ui.set_connected(true);
    ui.set_settings_tab(SettingsTab::Models);
    ui.set_model_settings_labels(
        Rc::new(VecModel::from(vec![
            SharedString::from("OpenRouter compatible model gateway"),
            SharedString::from("MiniMax API and speech"),
        ]))
        .into(),
    );
    let events = Rc::new(RefCell::new(Vec::new()));
    ui.on_action({
        let events = events.clone();
        move |action, _, index| {
            if action == Action::ChooseDefaultProvider {
                events.borrow_mut().push(index);
            }
        }
    });
    window.set_size(PhysicalSize::new(360, 700));
    ui.show().unwrap();
    window.draw_if_needed(|renderer| {
        let mut pixels = vec![slint::Rgb8Pixel::default(); 360 * 700];
        renderer.render(&mut pixels, 360);
    });
    let click = |x, y| {
        let position = LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        ui.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
        events.take()
    };
    let first_row = (120..285)
        .step_by(4)
        .find(|&y| click(225., y as f32) == [0])
        .expect("the long provider choice extends beyond a fixed column");
    assert!(
        (first_row + 40..first_row + 100)
            .step_by(4)
            .any(|y| click(42., y as f32) == [1]),
        "the next provider remains clickable on the following row"
    );
}

#[test]
fn search_results_open_from_the_main_row_and_hide_when_editing() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), Rc::default()))).unwrap();
    let ui = MainWindow::new().unwrap();
    window.set_size(PhysicalSize::new(1080, 690));
    ui.set_connected(true);
    ui.set_settings_open(false);
    ui.set_selected_project("work".into());
    ui.set_history_available(true);
    let events = Rc::new(RefCell::new(Vec::new()));
    ui.on_action({
        let events = events.clone();
        move |action, id, _| {
            if matches!(
                action,
                Action::Search | Action::OpenSearchResult | Action::CiteSearchResult
            ) {
                events.borrow_mut().push((action, id.to_string()));
            }
        }
    });
    ui.show().unwrap();
    let draw = || {
        window.draw_if_needed(|renderer| {
            let mut buffer = vec![slint::Rgb8Pixel::default(); 1080 * 690];
            renderer.render(&mut buffer, 1080);
        });
    };
    let click = |x, y| {
        let position = LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        ui.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
    };
    let key = |text: SharedString| {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    };
    draw();
    click(48., 74.);
    assert_eq!(ui.get_pane(), Pane::Search);
    draw();
    key("迎".into());
    key("新".into());
    key(Key::Return.into());
    assert_eq!(ui.get_search_text(), "迎新", "search is ready to type in");
    assert_eq!(events.take(), [(Action::Search, String::new())]);
    ui.set_search_results(
        Rc::new(VecModel::from(vec![SearchItem {
            key: "chat:welcome".into(),
            title: "周末迎新筹备".into(),
            excerpt: "".into(),
            category: "团队活动筹备 · 对话".into(),
            can_cite: true,
        }]))
        .into(),
    );
    ui.set_search_done(true);

    let row_y = (145..245)
        .step_by(4)
        .find(|&y| {
            click(540., y as f32);
            events.take() == [(Action::OpenSearchResult, "chat:welcome".into())]
        })
        .expect("the main search result is clickable");
    click(850., row_y as f32);
    assert_eq!(
        events.take(),
        [(Action::OpenSearchResult, "chat:welcome".into())]
    );

    assert!(
        (row_y..row_y + 120).step_by(4).any(|y| {
            click(372., y as f32);
            events.take() == [(Action::CiteSearchResult, "chat:welcome".into())]
        }),
        "a citation stays available when the duplicate excerpt is hidden"
    );

    click(540., 91.);
    key(Key::Backspace.into());
    assert_eq!(ui.get_search_text(), "迎");
    assert!(!ui.get_search_done());
    click(540., row_y as f32);
    assert!(events.take().is_empty(), "the previous matches are hidden");
}

#[test]
fn followup_controls_keep_the_conversation_open() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), Rc::default()))).unwrap();
    let ui = MainWindow::new().unwrap();
    window.set_size(PhysicalSize::new(1080, 690));
    ui.set_connected(true);
    ui.set_settings_open(false);
    ui.set_dot_conversation("assistant".into());
    ui.set_selected_thread("assistant".into());
    ui.set_followup_status("预计 复查".into());
    let events = Rc::new(RefCell::new(Vec::new()));
    ui.on_action({
        let events = events.clone();
        move |action, id, flag| {
            if matches!(action, Action::SetFollowup | Action::OpenAssistantUpdate) {
                events.borrow_mut().push((action, id.to_string(), flag));
            }
        }
    });
    ui.show().unwrap();
    window.draw_if_needed(|renderer| {
        let mut buffer = vec![slint::Rgb8Pixel::default(); 1080 * 690];
        renderer.render(&mut buffer, 1080);
    });
    let click = |x, y| {
        let position = LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        ui.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
    };
    let pause_y = (500..585)
        .step_by(4)
        .find(|&y| {
            click(980., y as f32);
            !events.borrow().is_empty()
        })
        .expect("pause beside the composer") as f32;
    assert_eq!(
        events.take(),
        [(Action::SetFollowup, "assistant".into(), 1)]
    );
    ui.set_followup_paused(true);
    click(980., pause_y);
    assert_eq!(
        events.take(),
        [(Action::SetFollowup, "assistant".into(), 0)]
    );
    assert!(ui.get_showing_composer());

    ui.set_assistant_unread_conversation("other-chat".into());
    ui.set_assistant_unread_title("选购计划".into());
    click(400., 81.);
    assert_eq!(events.take(), [(Action::OpenAssistantUpdate, "".into(), 0)]);
    ui.set_selected_thread("other-chat".into());
    click(400., 81.);
    assert!(events.take().is_empty());
}

#[test]
fn project_dialog_fits_its_actions_on_wide_and_narrow_windows() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), Rc::default()))).unwrap();
    let ui = MainWindow::new().unwrap();
    ui.set_connected(true);
    ui.set_settings_open(false);
    let saves = Rc::new(Cell::new(0));
    ui.on_action({
        let saves = saves.clone();
        move |action, _, _| {
            if action == Action::CreateProject {
                saves.set(saves.get() + 1);
            }
        }
    });
    ui.show().unwrap();

    for (index, (width, height, scale)) in [(1080_u32, 690_u32, 1.0_f32), (416, 520, 1.3)]
        .into_iter()
        .enumerate()
    {
        ui.window().dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        window.set_size(PhysicalSize::new(width, height));
        ui.set_name_dialog(NameDialog::Project);
        ui.set_item_name("课本整理".into());
        let (width, height) = (width as usize, height as usize);
        let mut pixels = vec![slint::Rgb8Pixel::default(); width * height];
        window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, width);
        });
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: "x".into() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: "x".into() });
        assert!(
            ui.get_item_name().contains('x'),
            "the dialog focuses the name field"
        );

        let rgb = |x, y| {
            let pixel: slint::Rgb8Pixel = pixels[y * width + x];
            (pixel.r, pixel.g, pixel.b)
        };
        let panel_bottom = (height / 2..height)
            .rfind(|&y| rgb(width / 2, y) == (255, 254, 250))
            .expect("dialog background");
        let in_save = |x, y| rgb(x, y) == (46, 81, 65);
        let save_bottom = (height / 2..panel_bottom)
            .rfind(|&y| (width / 2..width).any(|x| in_save(x, y)))
            .expect("visible save button");
        let bottom_inset = (panel_bottom - save_bottom) as f32 / scale;
        assert!(
            (14.0..=20.0).contains(&bottom_inset),
            "footer inset {bottom_inset}"
        );

        let y = save_bottom - (8.0 * scale) as usize;
        let x = (width / 2..width).find(|&x| in_save(x, y)).unwrap();
        let position = LogicalPosition::new(x as f32 / scale + 8.0, y as f32 / scale);
        let click_save = || {
            let button = PointerEventButton::Left;
            ui.window()
                .dispatch_event(WindowEvent::PointerPressed { position, button });
            ui.window()
                .dispatch_event(WindowEvent::PointerReleased { position, button });
        };
        ui.set_item_name("".into());
        click_save();
        assert_eq!(saves.get(), index);
        ui.set_item_name("课本整理".into());
        click_save();
        assert_eq!(saves.get(), index + 1);
        ui.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Escape.into(),
        });
        assert_eq!(ui.get_name_dialog(), NameDialog::Closed);
    }
}

#[test]
fn desktop_toolbar_aligns_and_chat_creation_keeps_its_scope() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), Rc::default()))).unwrap();
    let ui = MainWindow::new().unwrap();
    window.set_size(PhysicalSize::new(1080, 690));
    ui.set_connected(true);
    ui.set_settings_open(false);
    ui.set_projects(model(vec![Entry {
        id: "project".into(),
        label: "Project".into(),
    }]));
    ui.set_selected_project("project".into());
    ui.set_project_name("Project".into());
    let scopes = Rc::new(RefCell::new(Vec::new()));
    ui.on_action({
        let scopes = scopes.clone();
        move |action, id, _| {
            if action == Action::NewChat {
                scopes.borrow_mut().push(id.to_string());
            }
        }
    });
    ui.show().unwrap();
    window.draw_if_needed(|renderer| {
        let mut buffer = vec![slint::Rgb8Pixel::default(); 1080 * 690];
        renderer.render(&mut buffer, 1080);
        let pixel = |x: usize, y: usize| buffer[y * 1080 + x];
        assert_eq!(pixel(5, 5), pixel(500, 5));
        let divider = (32..80)
            .find(|&y| pixel(5, y) != pixel(5, 5))
            .expect("visible toolbar divider");
        assert_eq!(pixel(5, divider), pixel(500, divider));
    });

    let click = |x, y| {
        let position = LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        ui.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
    };
    click(80., 89.);
    assert!(scopes.borrow().is_empty());
    for y in (150..285).step_by(5) {
        click(40., y as f32);
        assert!(scopes.borrow().is_empty());
        click(215., y as f32);
        if !scopes.borrow().is_empty() {
            break;
        }
    }
    click(990., 28.);
    assert_eq!(scopes.borrow().as_slice(), ["", "project"]);
}

#[test]
fn collapsed_sidebar_keeps_chat_and_navigation_available() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let clock = Rc::new(Cell::new(Duration::ZERO));
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), clock.clone()))).unwrap();
    let ui = MainWindow::new().unwrap();
    window.set_size(PhysicalSize::new(1080, 690));
    ui.set_connected(true);
    ui.set_settings_open(false);
    ui.set_history_available(true);
    ui.set_selected_project("project".into());
    ui.set_selected_thread("chat".into());
    ui.set_draft("草稿".into());
    let new_chats = Rc::new(Cell::new(0));
    ui.on_action({
        let new_chats = new_chats.clone();
        move |action, id, _| {
            if action == Action::NewChat && id.is_empty() {
                new_chats.set(new_chats.get() + 1);
            }
        }
    });
    let archive_opened = Rc::new(Cell::new(false));
    ui.on_toggle_history({
        let archive_opened = archive_opened.clone();
        move || archive_opened.set(true)
    });
    ui.show().unwrap();
    let draw = || {
        window.draw_if_needed(|renderer| {
            let size = window.size();
            let mut buffer = vec![slint::Rgb8Pixel::default(); (size.width * size.height) as usize];
            renderer.render(&mut buffer, size.width as usize);
        });
    };
    let click = |x, y| {
        let position = LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        ui.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
    };

    draw();
    click(227., 28.);
    assert!(ui.get_sidebar_collapsed());
    draw();
    clock.set(Duration::from_millis(200));
    slint::platform::update_timers_and_animations();
    draw();
    assert_eq!(ui.get_selected_project(), "project");
    assert_eq!(ui.get_selected_thread(), "chat");
    assert_eq!(ui.get_draft(), "草稿");
    click(30., 89.);
    assert_eq!(new_chats.get(), 1);
    click(30., 619.);
    assert!(archive_opened.get());
    assert!(!ui.get_sidebar_collapsed());

    window.set_size(PhysicalSize::new(320, 690));
    ui.set_sidebar_collapsed(true);
    ui.set_nav_open(true);
    draw();
    click(270., 126.);
    assert_eq!(ui.get_name_dialog(), NameDialog::Project);
    ui.set_name_dialog(NameDialog::Closed);
    draw();
    click(270., 169.);
    assert_eq!(new_chats.get(), 2);
}

#[test]
fn dragging_changes_conversation_scope_and_context_menu_only_archives() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), Rc::default()))).unwrap();
    let ui = MainWindow::new().unwrap();
    window.set_size(PhysicalSize::new(1080, 690));
    ui.set_connected(true);
    ui.set_settings_open(false);
    ui.set_move_available(true);
    ui.set_history_available(true);
    ui.set_projects(model(vec![
        Entry {
            id: "project".into(),
            label: "Project".into(),
        },
        Entry {
            id: "other".into(),
            label: "Other project".into(),
        },
    ]));
    ui.set_selected_project("project".into());
    ui.set_threads(model(vec![Entry {
        id: "project-chat".into(),
        label: "Project conversation".into(),
    }]));
    ui.set_independent_threads(model(vec![Entry {
        id: "chat".into(),
        label: "Hello".into(),
    }]));
    // Install the in-process payload used by the sidebar. No system clipboard or app profile is involved.
    let transfer = ui.global::<ConversationTransfer>();
    transfer.on_start(|id, project| {
        let mut data = DataTransfer::default();
        data.set_user_data(Rc::new((id, project)));
        data
    });
    transfer.on_for_project(|data, project| {
        data.user_data()
            .and_then(|value| value.downcast::<(SharedString, SharedString)>().ok())
            .filter(|drag| drag.1 != project)
            .map_or_else(SharedString::default, |drag| drag.0.clone())
    });
    let events = Rc::new(RefCell::new(Vec::new()));
    ui.on_action({
        let events = events.clone();
        move |action, id, index| events.borrow_mut().push((action, id.to_string(), index))
    });
    ui.show().unwrap();
    window.draw_if_needed(|renderer| {
        let mut buffer = vec![slint::Rgb8Pixel::default(); 1080 * 690];
        renderer.render(&mut buffer, 1080);
    });
    let send = |event| ui.window().dispatch_event(event);
    let click = |y, button| {
        let position = LogicalPosition::new(80., y);
        send(WindowEvent::PointerPressed { position, button });
        send(WindowEvent::PointerReleased { position, button });
    };
    let mut row_positions = HashMap::new();
    for y in (120..420).step_by(5) {
        click(y as f32, PointerEventButton::Left);
        for (action, id, _) in events.borrow_mut().drain(..) {
            if matches!(action, Action::SelectProject | Action::SelectChat) {
                row_positions.insert(id, y as f32 - 10.);
            }
        }
    }
    let begin_drag = |from: &str, to: LogicalPosition| {
        let from = LogicalPosition::new(80., row_positions[from]);
        send(WindowEvent::PointerPressed {
            position: from,
            button: PointerEventButton::Left,
        });
        send(WindowEvent::PointerMoved {
            position: LogicalPosition::new(from.x, from.y - 9.),
        });
        transfer.set_pointer_x(to.x);
        transfer.set_pointer_y(to.y);
        send(WindowEvent::PointerMoved { position: to });
        slint::platform::update_timers_and_animations();
    };
    let drop_at = |to: LogicalPosition| {
        send(WindowEvent::PointerReleased {
            position: to,
            button: PointerEventButton::Left,
        });
        slint::platform::update_timers_and_animations();
        events.take()
    };
    for (from, to, action, target) in [
        ("chat", "project", Action::MoveChatToProject, 0),
        ("project-chat", "other", Action::MoveChatToProject, 1),
        ("project-chat", "chat", Action::MoveChatToIndependent, 0),
    ] {
        let destination = LogicalPosition::new(80., row_positions[to]);
        begin_drag(from, destination);
        assert_eq!(
            drop_at(destination),
            vec![(action, from.to_owned(), target)]
        );
    }
    let independent_header = LogicalPosition::new(215., row_positions["chat"] - 42.);
    begin_drag("project-chat", independent_header);
    assert_eq!(
        drop_at(independent_header),
        vec![(Action::MoveChatToIndependent, "project-chat".to_owned(), 0)]
    );
    let same_project = LogicalPosition::new(80., row_positions["project"]);
    begin_drag("project-chat", same_project);
    assert!(drop_at(same_project).is_empty());

    ui.set_independent_threads(model(Vec::new()));
    let preview_pixel = || {
        let mut pixel = None;
        ui.window().request_redraw();
        window.draw_if_needed(|renderer| {
            let mut buffer = vec![slint::Rgb8Pixel::default(); 1080 * 690];
            renderer.render(&mut buffer, 1080);
            pixel = Some(buffer[545 * 1080 + 275]);
        });
        pixel.unwrap()
    };
    let before_drag = preview_pixel();
    let background_below_independent = LogicalPosition::new(220., 515.);
    begin_drag("project-chat", background_below_independent);
    assert_eq!(transfer.get_drag_title(), "Project conversation");
    assert!(transfer.get_drag_from_project());
    assert_ne!(preview_pixel(), before_drag);
    assert_eq!(
        drop_at(background_below_independent),
        vec![(Action::MoveChatToIndependent, "project-chat".to_owned(), 0)]
    );
    assert!(transfer.get_drag_title().is_empty());
    assert_eq!(preview_pixel(), before_drag);

    ui.set_independent_threads(model(vec![Entry {
        id: "chat".into(),
        label: "Hello".into(),
    }]));

    ui.set_move_available(false);
    click(row_positions["project-chat"], PointerEventButton::Right);
    send(WindowEvent::KeyPressed {
        text: Key::Escape.into(),
    });
    assert!(events.take().is_empty());
    for (conversation, archived, flag) in [("project-chat", false, 1), ("chat", true, 0)] {
        ui.set_history_archived(archived);
        let row_y = row_positions[conversation] + if archived { 22. } else { 0. };
        click(row_y, PointerEventButton::Right);
        send(WindowEvent::KeyPressed {
            text: Key::DownArrow.into(),
        });
        send(WindowEvent::KeyPressed {
            text: Key::Return.into(),
        });
        assert_eq!(
            events.take(),
            vec![(Action::ArchiveConversation, conversation.to_owned(), flag)]
        );
    }
}

#[test]
fn mobile_chat_options_leave_the_draft_intact() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), Rc::default()))).unwrap();
    let ui = MainWindow::new().unwrap();
    window.set_size(PhysicalSize::new(360, 500));
    ui.set_use_window_insets(true);
    ui.set_connected(true);
    ui.set_settings_open(false);
    ui.set_attachments_available(true);
    ui.set_request_default_model("验收模型".into());
    ui.set_request_effort_labels(
        Rc::new(VecModel::from(vec![
            SharedString::from("跟随设置"),
            SharedString::from("高"),
        ]))
        .into(),
    );
    ui.set_draft("这条草稿会留在输入框。".into());
    ui.show().unwrap();

    let calls = Rc::new(RefCell::new(Vec::new()));
    ui.on_action({
        let calls = calls.clone();
        move |action, _, index| {
            if matches!(
                action,
                Action::LoadRequestModels | Action::ChooseRequestEffort | Action::Submit
            ) {
                calls.borrow_mut().push((action, index));
            }
        }
    });
    let draw = || {
        let mut pixels = vec![slint::Rgb8Pixel::default(); 360 * 500];
        ui.window().request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, 360);
        });
        let send_ink = (412..492)
            .filter(|y| {
                pixels[y * 360 + 294..y * 360 + 345]
                    .iter()
                    .any(|pixel| (pixel.r, pixel.g, pixel.b) == (0x2e, 0x51, 0x41))
            })
            .count();
        (send_ink, pixels[330 * 360 + 20])
    };
    let click = |x, y| {
        let position = LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        ui.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
    };
    let (short_button, canvas) = draw();
    let long_draft = "适合放入很多行的验收草稿。".repeat(14);
    ui.set_draft(long_draft.into());
    let (long_button, above_composer) = draw();
    assert!((30..=34).contains(&short_button), "send is a small circle");
    assert_eq!(
        short_button, long_button,
        "wrapping cannot grow the send button"
    );
    assert_eq!(
        canvas, above_composer,
        "the wrapped draft has a capped height"
    );
    let pasted = format!("reference-{}", "A1b2".repeat(68));
    ui.set_draft(pasted.as_str().into());
    let (pasted_button, above_paste) = draw();
    assert_eq!(
        short_button, pasted_button,
        "send stays inside the phone viewport"
    );
    assert_eq!(
        canvas, above_paste,
        "the pasted text scrolls within the composer"
    );
    assert_eq!(ui.get_draft(), pasted);
    ui.set_draft("这条草稿会留在输入框。".into());
    draw();

    click(92., 468.);
    slint::platform::update_timers_and_animations();
    assert_eq!(calls.take(), [(Action::LoadRequestModels, 0)]);
    draw();

    click(112., 464.);
    assert_eq!(calls.take(), [(Action::ChooseRequestEffort, 1)]);
    assert_eq!(ui.get_draft(), "这条草稿会留在输入框。");

    click(180., 100.);
    draw();
    click(320., 468.);
    assert_eq!(calls.take(), [(Action::Submit, 0)]);
    assert_eq!(ui.get_draft(), "这条草稿会留在输入框。");
}
