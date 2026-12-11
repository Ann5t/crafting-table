#![cfg(not(target_os = "android"))]

use crafting_table_app::{
    Action, CapabilityItem, CitationItem, ConversationTransfer, DeviceItem, DraftFileItem, Entry,
    MainWindow, MediaKind, NameDialog, Pane, ProviderSection, ReferencePreview, SearchItem,
    SettingsTab, SubagentRow, TimelineItem,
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
fn mobile_subagent_panel_stops_the_running_row_by_id() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let clock = Rc::new(Cell::new(Duration::from_millis(10)));
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), clock))).unwrap();
    let ui = MainWindow::new().unwrap();
    ui.set_use_window_insets(true);
    ui.set_connected(true);
    ui.set_settings_open(false);
    ui.set_subagents_available(true);
    ui.set_activity_open(true);
    ui.set_activity_agents_mode(true);
    ui.set_subagent_items(
        Rc::new(VecModel::from(vec![
            SubagentRow {
                id: "completed".into(),
                title: "核对目录".into(),
                status: "已完成".into(),
                result: "记录第 2 行。".into(),
                stoppable: false,
            },
            SubagentRow {
                id: "running".into(),
                title: "核对正文".into(),
                status: "执行中".into(),
                result: "".into(),
                stoppable: true,
            },
        ]))
        .into(),
    );
    let observed = Rc::new(RefCell::new(Vec::new()));
    let actions = observed.clone();
    ui.on_action(move |action, id, _| actions.borrow_mut().push((action, id)));
    window.set_size(PhysicalSize::new(360, 680));
    ui.show().unwrap();
    window.draw_if_needed(|renderer| {
        let mut pixels = vec![slint::Rgb8Pixel::default(); 360 * 680];
        renderer.render(&mut pixels, 360);
    });
    for y in (60..300).step_by(4) {
        let position = LogicalPosition::new(312., y as f32);
        ui.window().dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
        ui.window().dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
    }
    let actions = observed.borrow();
    assert!(
        actions
            .iter()
            .any(|(action, id)| *action == Action::StopSubagent && id == "running")
    );
    assert!(
        actions
            .iter()
            .all(|(action, id)| *action != Action::StopSubagent || id == "running")
    );
}

#[test]
fn mobile_swipes_open_and_close_navigation_without_stealing_vertical_scroll() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let clock = Rc::new(Cell::new(Duration::from_millis(10)));
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), clock.clone()))).unwrap();
    let ui = MainWindow::new().unwrap();
    ui.set_use_window_insets(true);
    ui.set_connected(true);
    ui.set_settings_open(false);
    window.set_size(PhysicalSize::new(360, 680));
    ui.show().unwrap();
    window.draw_if_needed(|renderer| {
        let mut pixels = vec![slint::Rgb8Pixel::default(); 360 * 680];
        renderer.render(&mut pixels, 360);
    });
    let press = |x, y| {
        ui.window().dispatch_event(WindowEvent::PointerPressed {
            position: LogicalPosition::new(x, y),
            button: PointerEventButton::Left,
        });
    };
    let move_to = |x, y| {
        clock.set(clock.get() + Duration::from_millis(16));
        ui.window().dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(x, y),
        });
    };
    let release = |x, y| {
        ui.window().dispatch_event(WindowEvent::PointerReleased {
            position: LogicalPosition::new(x, y),
            button: PointerEventButton::Left,
        });
        clock.set(clock.get() + Duration::from_millis(220));
        slint::platform::update_timers_and_animations();
    };

    press(38., 160.);
    move_to(74., 163.);
    assert_eq!(ui.get_navigation_reveal(), 36.);
    assert!(!ui.get_nav_open());
    release(74., 163.);
    assert!(!ui.get_nav_open());
    assert_eq!(ui.get_navigation_reveal(), 0.);

    press(154., 160.);
    move_to(192., 165.);
    assert_eq!(ui.get_navigation_reveal(), 38.);
    move_to(298., 166.);
    assert_eq!(ui.get_navigation_reveal(), 144.);
    release(298., 166.);
    assert!(ui.get_nav_open());
    assert_eq!(ui.get_navigation_reveal(), 360.);

    press(285., 200.);
    move_to(215., 205.);
    assert_eq!(ui.get_navigation_reveal(), 290.);
    move_to(115., 203.);
    release(115., 203.);
    assert!(!ui.get_nav_open());
    assert_eq!(ui.get_navigation_reveal(), 0.);

    press(274., 160.);
    move_to(306., 161.);
    assert_eq!(ui.get_navigation_reveal(), 32.);
    move_to(340., 163.);
    release(340., 163.);
    assert!(ui.get_nav_open());
    ui.set_nav_open(false);

    ui.set_settings_open(true);
    press(38., 160.);
    move_to(197., 166.);
    release(197., 166.);
    assert!(!ui.get_nav_open());
}

#[test]
fn mobile_system_back_closes_chat_layers_before_showing_navigation() {
    use crafting_table_app::ChatOption;
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), Rc::default()))).unwrap();
    let ui = MainWindow::new().unwrap();
    window.set_size(PhysicalSize::new(360, 650));
    ui.set_use_window_insets(true);
    ui.set_connected(true);
    ui.set_settings_open(false);
    ui.set_draft("仍在编辑的草稿".into());
    ui.show().unwrap();
    ui.set_pane(Pane::Versions);
    ui.set_preview_open(true);
    assert!(ui.get_mobile_back_available());

    ui.invoke_mobile_back();
    assert!(!ui.get_preview_open());
    assert_eq!(ui.get_pane(), Pane::Versions);
    ui.invoke_mobile_back();
    assert_eq!(ui.get_pane(), Pane::Materials);
    ui.invoke_mobile_back();
    assert_eq!(ui.get_pane(), Pane::Conversation);

    ui.set_chat_option(ChatOption::Effort);
    ui.invoke_mobile_back();
    assert_eq!(ui.get_chat_option(), ChatOption::Closed);
    assert!(!ui.get_nav_open());
    ui.invoke_mobile_back();
    assert!(ui.get_nav_open());
    assert_eq!(ui.get_draft(), "仍在编辑的草稿");
    assert!(!ui.get_mobile_back_available());
}

#[test]
fn quick_horizontal_swipe_scrolls_attachment_cards_before_the_vertical_view_takes_over() {
    use crafting_table_app::PageFile;
    use slint::{Image, Rgb8Pixel, SharedPixelBuffer};

    const WIDTH: usize = 360;
    const HEIGHT: usize = 680;
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let clock = Rc::new(Cell::new(Duration::from_millis(10)));
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), clock.clone()))).unwrap();
    let ui = MainWindow::new().unwrap();
    ui.set_use_window_insets(true);
    ui.set_connected(true);
    ui.set_settings_open(false);
    ui.set_follow_latest(true);
    let offset_clock = clock.clone();
    ui.on_gesture_clock_ms(move || offset_clock.get().as_secs_f32() * 1000.);
    let pages = (0..6)
        .map(|index| {
            let mut thumbnail = SharedPixelBuffer::<Rgb8Pixel>::new(24, 24);
            thumbnail.make_mut_slice().fill(Rgb8Pixel {
                r: 63 + index * 31,
                g: 56,
                b: 179,
            });
            PageFile {
                name: format!("Page {}", index + 1).into(),
                requested: true,
                thumbnail: Image::from_rgb8(thumbnail),
            }
        })
        .collect::<Vec<_>>();
    ui.set_turns(
        Rc::new(VecModel::from(vec![TimelineItem {
            id: "qa-horizontal".into(),
            result: "The preceding pages.\n\n".repeat(66).into(),
            status: "已完成".into(),
            page_files: Rc::new(VecModel::from(pages)).into(),
            ..Default::default()
        }]))
        .into(),
    );
    window.set_size(PhysicalSize::new(WIDTH as u32, HEIGHT as u32));
    ui.show().unwrap();
    let pixels = RefCell::new(vec![Rgb8Pixel::default(); WIDTH * HEIGHT]);
    let render = || {
        slint::platform::update_timers_and_animations();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels.borrow_mut(), WIDTH);
        });
        pixels.borrow().clone()
    };
    let first = |pixel: &Rgb8Pixel| (pixel.r, pixel.g, pixel.b) == (63, 56, 179);
    let initial = render();
    let first_pixel = initial
        .iter()
        .position(first)
        .expect("the first page is visible");
    let rail_y = (first_pixel / WIDTH + 22) as f32;
    let initial_y = ui.get_conversation_offset();
    let button = PointerEventButton::Left;
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: LogicalPosition::new(245., rail_y),
        button,
    });
    clock.set(Duration::from_millis(39));
    ui.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(104., rail_y + 5.),
    });
    let moving = render();
    assert!(
        !moving.iter().any(first),
        "a quick swipe moves the first page out of view before release"
    );
    assert_eq!(ui.get_conversation_offset(), initial_y);
    clock.set(Duration::from_millis(75));
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: LogicalPosition::new(86., rail_y + 7.),
        button,
    });
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: LogicalPosition::new(125., rail_y),
        button,
    });
    clock.set(Duration::from_millis(91));
    ui.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(280., rail_y + 4.),
    });
    render();
    assert_eq!(
        ui.get_navigation_reveal(),
        0.,
        "a right swipe on the attachment row belongs to the cards"
    );
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: LogicalPosition::new(280., rail_y + 4.),
        button,
    });
    assert!(!ui.get_nav_open());
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: LogicalPosition::new(190., rail_y),
        button,
    });
    let marker_row = |pixels: &[Rgb8Pixel]| {
        pixels
            .iter()
            .position(|p| p.g == 56 && p.b == 179)
            .expect("an attachment thumbnail is visible")
            / WIDTH
    };
    let rail_before = marker_row(&render());
    clock.set(Duration::from_millis(110));
    ui.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(197., rail_y + 36.),
    });
    assert!(
        !ui.get_follow_latest() && marker_row(&render()) > rail_before,
        "a vertical swipe starting on the attachment rail scrolls the chat"
    );
}

#[test]
fn long_mobile_chat_keeps_scrolling_during_reply_layout_updates() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let clock = Rc::new(Cell::new(Duration::from_millis(5)));
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), clock.clone()))).unwrap();
    let ui = MainWindow::new().unwrap();
    ui.set_use_window_insets(true);
    ui.set_connected(true);
    ui.set_settings_open(false);
    ui.set_follow_latest(false);
    ui.set_conversation_offset(-700.);
    let content = "A long reply. The next paragraph gives more details.\n".repeat(22);
    let turns = Rc::new(VecModel::from(
        (0..24)
            .map(|index| TimelineItem {
                id: index.to_string().into(),
                prompt: "Read this answer".into(),
                result: content.as_str().into(),
                status: "已完成".into(),
                ..TimelineItem::default()
            })
            .collect::<Vec<_>>(),
    ));
    ui.set_turns(turns.clone().into());
    window.set_size(PhysicalSize::new(360, 680));
    ui.show().unwrap();
    let draw = || {
        clock.set(clock.get() + Duration::from_millis(16));
        slint::platform::update_timers_and_animations();
        window.draw_if_needed(|renderer| {
            let mut pixels = vec![slint::Rgb8Pixel::default(); 360 * 680];
            renderer.render(&mut pixels, 360);
        });
    };
    let press = |x, y| {
        ui.window().dispatch_event(WindowEvent::PointerPressed {
            position: LogicalPosition::new(x, y),
            button: PointerEventButton::Left,
        });
    };
    let move_to = |x, y| {
        ui.window().dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(x, y),
        });
        draw();
    };
    let release = |x, y| {
        ui.window().dispatch_event(WindowEvent::PointerReleased {
            position: LogicalPosition::new(x, y),
            button: PointerEventButton::Left,
        });
    };
    draw();
    assert_eq!(ui.get_conversation_offset(), -700.);

    press(150., 180.);
    move_to(205., 274.);
    let moving_up = ui.get_conversation_offset();
    assert!(
        moving_up > -700.,
        "a fast diagonal vertical drag reaches the chat"
    );
    turns.push(TimelineItem {
        id: "streaming".into(),
        live_reply: content.as_str().into(),
        ..TimelineItem::default()
    });
    draw();
    assert_eq!(ui.get_conversation_offset(), moving_up);
    move_to(220., 410.);
    assert!(ui.get_conversation_offset() > moving_up);
    release(220., 410.);

    let prior = ui.get_conversation_offset();
    press(185., 440.);
    move_to(210., 220.);
    assert!(
        ui.get_conversation_offset() < moving_up,
        "chat offset is {} after a 220px upward drag from {prior}, versus {moving_up} during the previous drag",
        ui.get_conversation_offset()
    );
    release(210., 220.);
    assert!(!ui.get_follow_latest());
    assert!(!ui.get_nav_open());
}

#[test]
fn device_capability_settings_open_and_toggle_on_a_narrow_window() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), Rc::default()))).unwrap();
    let ui = MainWindow::new().unwrap();
    ui.set_use_window_insets(true);
    ui.set_connected(true);
    ui.set_settings_tab(SettingsTab::Devices);
    ui.set_device_capabilities_available(true);
    ui.set_execution_devices(
        Rc::new(VecModel::from(vec![DeviceItem {
            id: "qa-windows".into(),
            label: "Windows 验收".into(),
            status: "在线".into(),
            online: true,
            registered: true,
            ..Default::default()
        }]))
        .into(),
    );
    ui.set_settings_open(true);
    let events = Rc::new(RefCell::new(Vec::new()));
    let weak = ui.as_weak();
    ui.on_action({
        let events = events.clone();
        move |action, id, argument| {
            events.borrow_mut().push((action, id.to_string(), argument));
            if action == Action::OpenDeviceCapabilities {
                let ui = weak.upgrade().unwrap();
                ui.set_capability_device(id);
                ui.set_capability_hardware("Windows".into());
                ui.set_capability_loaded(true);
                ui.set_capability_rows(
                    Rc::new(VecModel::from(vec![CapabilityItem {
                        id: "thermal-sim".into(),
                        label: "MATLAB 热仿真".into(),
                        status: "已核验".into(),
                        enabled: true,
                        ready: true,
                        ..Default::default()
                    }]))
                    .into(),
                );
            }
        }
    });
    window.set_size(PhysicalSize::new(360, 700));
    ui.show().unwrap();
    let draw = || {
        window.draw_if_needed(|renderer| {
            renderer.render(&mut vec![slint::Rgb8Pixel::default(); 360 * 700], 360);
        })
    };
    let click = |x: f32, y: f32| {
        let position = LogicalPosition::new(x, y);
        ui.window().dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
        ui.window().dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
    };
    draw();
    let details_y = (104..250)
        .step_by(4)
        .find(|y| {
            click(314.0, *y as f32);
            ui.get_capability_device() == "qa-windows"
        })
        .expect("The device row should open capabilities");
    assert!(events.borrow().contains(&(
        Action::OpenDeviceCapabilities,
        "qa-windows".to_owned(),
        0
    )));
    draw();
    assert!(
        (details_y + 18..490).step_by(4).any(|y| {
            click(309.0, y as f32);
            events
                .borrow()
                .contains(&(Action::ToggleDeviceCapability, "thermal-sim".to_owned(), 0))
        }),
        "The capability can be disabled from the panel"
    );
}

#[test]
fn long_model_settings_choices_use_the_available_row_width() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), Rc::default()))).unwrap();
    let ui = MainWindow::new().unwrap();
    ui.set_use_window_insets(true);
    ui.set_connected(true);
    ui.set_settings_open(true);
    ui.set_settings_tab(SettingsTab::Models);
    ui.set_chat_default_summary("聊天默认 · MiniMax".into());
    ui.set_model_provider_sections(
        Rc::new(VecModel::from(vec![ProviderSection {
            label: "自定义连接".into(),
            choices: Rc::new(VecModel::from(vec![
                SharedString::from("OpenRouter compatible model gateway"),
                SharedString::from("MiniMax API and speech"),
            ]))
            .into(),
            configured: Rc::new(VecModel::from(vec![true, false])).into(),
            indices: Rc::new(VecModel::from(vec![4, 1])).into(),
        }]))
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
    let first_row = (80..240)
        .step_by(4)
        .find(|&y| click(225., y as f32) == [4])
        .expect("the long provider choice extends beyond a fixed column");
    assert_eq!(ui.get_settings_tab(), SettingsTab::ModelConnection);
    ui.invoke_mobile_back();
    assert_eq!(ui.get_settings_tab(), SettingsTab::Models);
    assert!(
        (first_row + 40..first_row + 100)
            .step_by(4)
            .any(|y| click(42., y as f32) == [1]),
        "the next provider remains clickable on the following row"
    );
    ui.invoke_mobile_back();
    ui.invoke_mobile_back();
    assert_eq!(ui.get_settings_tab(), SettingsTab::Home);
    assert!(ui.get_settings_open());
    ui.invoke_mobile_back();
    assert!(!ui.get_settings_open());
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
    ui.set_followup_status("助手 · 等待复查".into());
    ui.set_followup_can_toggle(true);
    ui.set_followup_check_id("scheduled-check".into());
    let events = Rc::new(RefCell::new(Vec::new()));
    ui.on_action({
        let events = events.clone();
        move |action, id, flag| {
            if matches!(
                action,
                Action::SetFollowup | Action::CheckFollowup | Action::OpenAssistantUpdate
            ) {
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
    assert!(
        (760..966).step_by(5).any(|x| {
            click(x as f32, pause_y);
            !events.borrow().is_empty()
        }),
        "immediate recheck beside the composer"
    );
    assert_eq!(
        events.take(),
        [(Action::CheckFollowup, "assistant".into(), 0)]
    );
    ui.set_followup_paused(true);
    ui.set_followup_check_id("".into());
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
fn mobile_project_delete_targets_the_open_project_after_confirmation() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), Rc::default()))).unwrap();
    let ui = MainWindow::new().unwrap();
    window.set_size(PhysicalSize::new(360, 620));
    ui.set_use_window_insets(true);
    ui.set_connected(true);
    ui.set_settings_open(false);
    ui.set_project_delete_available(true);
    ui.set_project_name("旧项目".into());
    ui.set_selected_project("old-project".into());
    ui.show().unwrap();

    let events = Rc::new(RefCell::new(Vec::new()));
    ui.on_action({
        let events = events.clone();
        move |action, id, _| {
            if action == Action::DeleteProject {
                events.borrow_mut().push(id);
            }
        }
    });
    let draw = || {
        let mut pixels = vec![slint::Rgb8Pixel::default(); 360 * 620];
        ui.window().request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, 360);
        });
        pixels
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
    click(325., 24.);
    draw();
    click(275., 123.);
    assert_eq!(ui.get_name_dialog(), NameDialog::DeleteProject);
    assert!(events.borrow().is_empty());
    let pixels = draw();
    let button = (330..420)
        .flat_map(|y| (220..340).map(move |x| (x, y)))
        .find(|(x, y)| {
            let pixel = pixels[y * 360 + x];
            (pixel.r, pixel.g, pixel.b) == (155, 57, 43)
        })
        .expect("the delete action has a visible danger control");
    click(button.0 as f32 + 7.0, button.1 as f32 + 7.0);
    assert_eq!(events.borrow().as_slice(), ["old-project"]);
}

#[test]
fn desktop_reference_keeps_the_chat_open_beside_it() {
    check_reference_view(false);
}

#[test]
fn mobile_reference_covers_chat_and_returns_to_the_same_reading_position() {
    check_reference_view(true);
}

fn check_reference_view(mobile: bool) {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let clock = Rc::new(Cell::new(Duration::ZERO));
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), clock.clone()))).unwrap();
    let ui = MainWindow::new().unwrap();
    let (width, height) = if mobile { (360, 680) } else { (1080, 690) };
    window.set_size(PhysicalSize::new(width, height));
    ui.set_use_window_insets(mobile);
    ui.set_connected(true);
    ui.set_settings_open(false);
    ui.set_selected_thread("measurement".into());
    ui.set_conversation_name("温度数据".into());
    ui.set_draft("准备补充一个问题".into());
    ui.set_follow_latest(false);
    ui.set_conversation_offset(-40.);
    let citations = Rc::new(VecModel::from(vec![CitationItem {
        title: "测量数据.txt".into(),
        detail: "资料 · 第 2 版".into(),
        excerpt: "37.97 °C".into(),
    }]));
    ui.set_turns(
        Rc::new(VecModel::from(vec![
            TimelineItem {
                id: "reply".into(),
                conversation: "measurement".into(),
                prompt: "使用第二版数据。".into(),
                result: "记录了温度读数。".into(),
                status: "已完成".into(),
                citations: citations.into(),
                ..Default::default()
            },
            TimelineItem {
                id: "longer-reply".into(),
                conversation: "measurement".into(),
                result: "同一对话的后续记录。\n".repeat(50).into(),
                status: "已完成".into(),
                ..Default::default()
            },
        ]))
        .into(),
    );
    ui.on_action({
        let weak = ui.as_weak();
        move |action, id, index| {
            if action == Action::OpenCitation {
                assert_eq!(id, "reply");
                assert_eq!(index, 0);
                let ui = weak.unwrap();
                ui.set_preview_title("测量数据.txt".into());
                ui.set_preview_reference(ReferencePreview {
                    title: "测量数据.txt".into(),
                    detail: "资料 · 第 2 版".into(),
                    ..Default::default()
                });
                ui.set_preview_kind(MediaKind::Document);
                ui.set_preview_text("37.97 °C".into());
                ui.set_preview_open(true);
            }
        }
    });
    ui.show().unwrap();
    let draw = || {
        clock.set(clock.get() + Duration::from_millis(16));
        slint::platform::update_timers_and_animations();
        window.draw_if_needed(|renderer| {
            let mut buffer = vec![slint::Rgb8Pixel::default(); width as usize * height as usize];
            renderer.render(&mut buffer, width as usize);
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
    let offset = ui.get_conversation_offset();
    let citation_x = if mobile { 40. } else { 345. };
    let citation_y = (60..246)
        .step_by(4)
        .find(|&y| {
            click(citation_x, y as f32);
            ui.get_preview_open()
        })
        .expect("the cited material is opened from its button in the reply");
    draw();
    assert_eq!(ui.get_pane(), Pane::Conversation);
    assert_eq!(ui.get_selected_thread(), "measurement");
    assert_eq!(ui.get_reference_covers_chat(), mobile);
    assert_eq!(ui.get_showing_composer(), !mobile);
    if mobile {
        ui.invoke_mobile_back();
    } else {
        click(width as f32 - 25., 28.);
    }
    draw();
    assert!(
        !ui.get_preview_open(),
        "the viewer has its own close control"
    );
    assert_eq!(ui.get_draft(), "准备补充一个问题");
    assert_eq!(ui.get_selected_thread(), "measurement");
    assert_eq!(ui.get_conversation_offset(), offset);
    assert!(!ui.get_follow_latest());
    assert!(ui.get_showing_composer());
    if !mobile {
        click(citation_x, citation_y as f32);
        draw();
        assert!(ui.get_preview_open());
        ui.set_selected_thread("other".into());
        draw();
        assert!(
            !ui.get_preview_open(),
            "the old reference closes on chat switch"
        );
    }
}

#[test]
fn sharpening_a_pdf_keeps_the_page_at_the_same_size() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), Rc::default()))).unwrap();
    let ui = MainWindow::new().unwrap();
    window.set_size(PhysicalSize::new(360, 620));
    ui.set_use_window_insets(true);
    ui.set_preview_kind(MediaKind::Pdf);
    ui.set_preview_title("试读.pdf".into());
    ui.set_preview_pdf_aspect(1.6);
    ui.set_preview_count(388);
    ui.set_preview_position(12);
    ui.set_preview_open(true);
    ui.show().unwrap();

    let page_bounds = |width, height| {
        let color = slint::Rgb8Pixel {
            r: 221,
            g: 31,
            b: 53,
        };
        let mut page = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::new(width, height);
        page.make_mut_slice().fill(color);
        ui.set_preview_image(slint::Image::from_rgb8(page));
        let mut pixels = vec![slint::Rgb8Pixel::default(); 360 * 620];
        ui.window().request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, 360);
        });
        let rows = pixels
            .as_chunks::<360>()
            .0
            .iter()
            .filter(|row| row.contains(&color));
        let page_width = rows
            .clone()
            .map(|row| row.iter().filter(|&&pixel| pixel == color).count())
            .max()
            .unwrap();
        (page_width, rows.count())
    };
    let thumb = page_bounds(320, 200);
    assert_eq!(thumb, page_bounds(1600, 1000));
    let (width, height) = thumb;
    assert!((300..360).contains(&width));
    assert!((width * 5).abs_diff(height * 8) <= 8, "{width} × {height}");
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
fn mobile_conversation_hold_releases_to_the_menu_or_moves_to_the_drop_destination() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let clock = Rc::new(Cell::new(Duration::from_millis(10)));
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), clock.clone()))).unwrap();
    let ui = MainWindow::new().unwrap();
    window.set_size(PhysicalSize::new(360, 680));
    ui.set_use_window_insets(true);
    ui.set_connected(true);
    ui.set_settings_open(false);
    ui.set_nav_open(true);
    ui.set_move_available(true);
    ui.set_history_available(true);
    ui.set_projects(model(vec![Entry {
        id: "project".into(),
        label: "Project".into(),
    }]));
    ui.set_selected_project("project".into());
    ui.set_threads(model(vec![Entry {
        id: "project-chat".into(),
        label: "In project".into(),
    }]));
    ui.set_independent_threads(model(vec![Entry {
        id: "chat".into(),
        label: "Independent".into(),
    }]));
    let actions = Rc::new(RefCell::new(Vec::new()));
    ui.on_action({
        let actions = actions.clone();
        move |action, id, index| actions.borrow_mut().push((action, id.to_string(), index))
    });
    ui.show().unwrap();
    window.draw_if_needed(|renderer| {
        let mut pixels = vec![slint::Rgb8Pixel::default(); 360 * 680];
        renderer.render(&mut pixels, 360);
    });
    let send = |event| ui.window().dispatch_event(event);
    let tick = |millis| {
        clock.set(clock.get() + Duration::from_millis(millis));
        slint::platform::update_timers_and_animations();
    };
    let down = |position| {
        send(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        })
    };
    let up = |position| {
        send(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
        tick(20);
    };
    let mut positions = HashMap::new();
    for y in (117..440).step_by(4) {
        let point = LogicalPosition::new(72., y as f32);
        down(point);
        up(point);
        for (action, id, _) in actions.take() {
            if matches!(action, Action::SelectProject | Action::SelectChat) {
                positions
                    .entry(id)
                    .or_insert(LogicalPosition::new(72., y as f32 + 16.));
            }
        }
    }
    let transfer = ui.global::<ConversationTransfer>();
    let hold = |point| {
        down(point);
        tick(150);
        tick(570);
        assert!(transfer.get_touch_held());
    };
    let chat = positions["chat"];
    hold(chat);
    up(chat);
    assert!(actions.take().is_empty());
    send(WindowEvent::KeyPressed {
        text: Key::DownArrow.into(),
    });
    send(WindowEvent::KeyPressed {
        text: Key::Return.into(),
    });
    assert_eq!(
        actions.take(),
        vec![(Action::ArchiveConversation, "chat".to_owned(), 1)]
    );

    for (from, to, verb) in [
        ("chat", "project", Action::MoveChatToProject),
        ("project-chat", "chat", Action::MoveChatToIndependent),
    ] {
        hold(positions[from]);
        send(WindowEvent::PointerMoved {
            position: positions[to],
        });
        assert!(!transfer.get_drag_title().is_empty());
        up(positions[to]);
        assert_eq!(actions.take(), vec![(verb, from.to_owned(), 0)]);
        assert!(transfer.get_drag_title().is_empty());
        assert!(ui.get_nav_open());
    }
    // A compatibility layer may coalesce pointer moves into the release position.
    hold(positions["project-chat"]);
    up(chat);
    assert_eq!(
        actions.take(),
        vec![(Action::MoveChatToIndependent, "project-chat".to_owned(), 0)]
    );
    hold(positions["project-chat"]);
    send(WindowEvent::PointerMoved {
        position: positions["project"],
    });
    up(positions["project"]);
    assert!(actions.take().is_empty());

    down(chat);
    tick(160);
    send(WindowEvent::PointerMoved {
        position: LogicalPosition::new(chat.x, chat.y + 14.),
    });
    tick(750);
    assert!(!transfer.get_touch_held());
    up(chat);
    assert_eq!(actions.take(), vec![]);
}

#[test]
fn mobile_chat_options_and_a_growing_editor_keep_the_draft() {
    use crafting_table_app::{ChatOption, DeviceChoice, ModelGroup, Theme};
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), Rc::default()))).unwrap();
    let ui = MainWindow::new().unwrap();
    window.set_size(PhysicalSize::new(360, 500));
    ui.set_use_window_insets(true);
    ui.global::<Theme>().set_mobile(true);
    ui.set_connected(true);
    ui.set_settings_open(false);
    ui.set_attachments_available(true);
    ui.set_request_default_model("验收模型".into());
    let group = ModelGroup {
        id: "deepseek".into(),
        label: "DeepSeek".into(),
        icon: "wave".into(),
        choice: 1,
        active: true,
        selected: 0,
        models: Rc::new(VecModel::from(
            (1..=12)
                .map(|index| format!("验收模型 {index:02}").into())
                .collect::<Vec<_>>(),
        ))
        .into(),
        ..Default::default()
    };
    ui.set_request_model_groups(Rc::new(VecModel::from(vec![group.clone()])).into());
    ui.set_request_active_model_group(group);
    ui.set_request_effort_labels(
        Rc::new(VecModel::from(vec!["低".into(), "中".into(), "高".into()])).into(),
    );
    ui.set_target_devices(
        Rc::new(VecModel::from(vec![
            DeviceChoice {
                label: "自动".into(),
                short: "自动".into(),
                icon: "auto".into(),
            },
            DeviceChoice {
                label: "Windows".into(),
                short: "Windows".into(),
                icon: "windows".into(),
            },
        ]))
        .into(),
    );
    let short = "草稿留在这里";
    ui.set_draft(short.into());
    ui.show().unwrap();

    let calls = Rc::new(RefCell::new(Vec::new()));
    ui.on_action({
        let calls = calls.clone();
        move |action, id, index| {
            if action != Action::LoadRequestModels {
                calls.borrow_mut().push((action, id.to_string(), index));
            }
        }
    });
    let draw = |height: usize| {
        let mut pixels = vec![slint::Rgb8Pixel::default(); 360 * height];
        ui.window().request_redraw();
        slint::platform::update_timers_and_animations();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, 360);
        });
        let composer_top = (60..height)
            .find(|y| {
                let p = pixels[y * 360 + 63];
                (p.r, p.g, p.b) == (255, 254, 250)
            })
            .expect("editor surface is visible");
        (composer_top, pixels)
    };
    let click = |x, y| {
        let position = LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        ui.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
    };
    let (compact_top, compact) = draw(500);
    click(170., compact_top as f32 + 22.);
    assert_eq!(
        draw(500).0,
        compact_top,
        "focus alone keeps the short editor compact"
    );

    let long = "第一行草稿
第二行草稿
"
    .repeat(10);
    ui.set_draft(long.as_str().into());
    let (grown_top, grown) = draw(500);
    assert!(grown_top < compact_top, "several lines grow the editor");
    assert_eq!(
        compact[469 * 360 + 321],
        grown[469 * 360 + 321],
        "typing does not move the send control"
    );
    click(75., grown_top as f32 - 17.);
    let expanded_top = draw(500).0;
    assert!(
        expanded_top < grown_top,
        "a wrapped draft exposes the expand control"
    );
    click(75., expanded_top as f32 - 17.);
    assert_eq!(
        draw(500).0,
        grown_top,
        "collapse restores the auto-growing height"
    );
    assert_eq!(ui.get_draft(), long);

    ui.set_draft(short.into());
    let (editor_top, closed) = draw(500);
    let pin_at = |y: usize| {
        closed[y * 360 + 359]
            == slint::Rgb8Pixel {
                r: 240,
                g: 239,
                b: 233,
            }
    };
    let pins: Vec<_> = (70..editor_top)
        .filter(|&y| pin_at(y) && !pin_at(y - 1))
        .map(|y| y as f32 + 16.)
        .collect();
    assert_eq!(
        pins.len(),
        4,
        "the four buttons are flush with the right edge"
    );
    for (y, option) in pins.iter().zip([
        ChatOption::Device,
        ChatOption::Connection,
        ChatOption::Model,
        ChatOption::Effort,
    ]) {
        draw(500);
        click(334., *y);
        assert_eq!(ui.get_chat_option(), option);
        assert_eq!(ui.get_draft(), short);
    }
    draw(500);
    let effort_y = pins[3] - 35.;
    let button = PointerEventButton::Left;
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: LogicalPosition::new(65., effort_y),
        button,
    });
    ui.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(270., effort_y),
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: LogicalPosition::new(270., effort_y),
        button,
    });
    assert_eq!(
        calls.take(),
        [(Action::ChooseRequestEffort, "".to_owned(), 2)]
    );
    assert_eq!(ui.get_chat_option(), ChatOption::Effort);
    assert_eq!(ui.get_draft(), short);

    click(334., pins[2]);
    assert_eq!(ui.get_chat_option(), ChatOption::Model);
    let (_, before_swipe) = draw(500);
    let model_y = pins[2] + 18.;
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: LogicalPosition::new(245., model_y),
        button,
    });
    ui.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(80., model_y),
    });
    let (_, after_swipe) = draw(500);
    assert_ne!(
        &before_swipe[(model_y as usize - 12) * 360..(model_y as usize + 12) * 360],
        &after_swipe[(model_y as usize - 12) * 360..(model_y as usize + 12) * 360],
        "a fast horizontal swipe scrolls the options without closing the panel",
    );
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: LogicalPosition::new(78., model_y),
        button,
    });
    draw(500);
    assert_eq!(ui.get_chat_option(), ChatOption::Model);
    assert!(!ui.get_nav_open());
    click(171., model_y);
    let selected = calls.take();
    assert!(
        matches!(selected.as_slice(), [(Action::ChooseRequestModel, id, index)]
        if id == "deepseek" && *index >= 2),
        "{selected:?}"
    );
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: "字".into() });
    assert!(
        ui.get_draft().contains('字'),
        "choosing a model leaves the editor focused"
    );

    ui.set_turns(
        Rc::new(VecModel::from(vec![TimelineItem {
            id: "running".into(),
            stop_reply: true,
            ..Default::default()
        }]))
        .into(),
    );
    draw(500);
    click(292., 469.);
    assert_eq!(calls.take(), [(Action::StopReply, "running".to_owned(), 0)]);

    window.set_size(PhysicalSize::new(360, 310));
    ui.set_draft_attachments(
        Rc::new(VecModel::from(
            (1..=10)
                .map(|file| DraftFileItem {
                    name: format!("附件 {file}.pdf").into(),
                    format: "PDF".into(),
                    ..Default::default()
                })
                .collect::<Vec<_>>(),
        ))
        .into(),
    );
    draw(310);
    click(321., 279.);
    assert_eq!(calls.take(), [(Action::Submit, "".to_owned(), 0)]);
}

#[test]
fn mobile_attachment_icons_open_each_available_source() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone(), Rc::default()))).unwrap();
    let ui = MainWindow::new().unwrap();
    window.set_size(PhysicalSize::new(360, 500));
    ui.set_use_window_insets(true);
    ui.global::<crafting_table_app::Theme>().set_mobile(true);
    ui.set_connected(true);
    ui.set_settings_open(false);
    ui.set_attachments_available(true);
    ui.set_camera_available(true);
    ui.set_photo_picker_available(true);
    ui.set_draft("验收草稿".into());
    ui.show().unwrap();

    let actions = Rc::new(RefCell::new(Vec::new()));
    ui.on_action({
        let actions = actions.clone();
        move |action, _, _| actions.borrow_mut().push(action)
    });
    let mut frame = vec![slint::Rgb8Pixel::default(); 360 * 500];
    let mut click = |x, y| {
        let position = LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        ui.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
        slint::platform::update_timers_and_animations();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, 360);
        });
    };
    for (x, action) in [
        (32., Action::Attach),
        (71., Action::ChoosePhotos),
        (111., Action::TakePhoto),
    ] {
        click(x, 468.);
        assert_eq!(actions.take(), [action]);
        assert_eq!(ui.get_draft(), "验收草稿");
    }

    ui.set_camera_available(false);
    click(72., 468.);
    assert_eq!(actions.take(), [Action::ChoosePhotos]);
    ui.set_photo_picker_available(false);
    click(37., 468.);
    assert_eq!(actions.take(), [Action::Attach]);
}
