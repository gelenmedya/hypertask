#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(windows))]
compile_error!("HyperTask is a Windows task manager");

mod app;
mod args;
mod blocking;
mod chart;
mod collector;
mod connections;
mod empty;
mod elevate;
mod format;
mod glass;
mod gpumem;
mod history;
mod leaks;
mod rules;
mod i18n;
mod i18n_en;
mod icons;
mod inspector;
mod keys;
mod look;
mod motion;
mod palette;
mod perf;
mod pick;
mod power;
mod search;
mod sensors;
mod services;
mod startup;
mod skeleton;
mod shortcut;
mod procs;
mod rail;
mod registry;
mod recording;
mod snapshot;
mod state;
mod statusbar;
mod text;
mod win;

use futures::StreamExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{TitleBar, WindowExt as _};
use gpui_kit::*;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let args = args::parse(std::env::args().skip(1));
    i18n::init(args.lang.as_deref());
    // The elevated helper (gelenmedya/hypertask#1): it does its one job — the Task Manager replacement's
    // registry write, or the real Task Manager's debugged start for an administrator account — and exits
    // before any pipe is claimed or window opened, so an elevated start never shows a window of its own.
    // An unelevated start with the flag is refused in `elevate::run`.
    if let Some(job) = args.job {
        std::process::exit(elevate::run(job) as i32);
    }
    // Being removed by rustyfiles (its add-on list names this argument): the Task Manager replacement is
    // turned off first, or `taskmgr.exe` would go on starting a HyperTask that is no longer there and Windows
    // would say it cannot find taskmgr.exe (a Discord report, 2026-12-23).
    if args.uninstall {
        std::process::exit(elevate::uninstall(args.lang.as_deref(), args.theme.as_deref()) as i32);
    }
    let theme = args.theme.as_deref().map(look::rf_settings::ThemePref::from_setting);
    if let Some(pid) = args.after {
        win::single::wait_for_exit(pid);
    }
    let shows = match win::single::claim() {
        win::single::Claim::Shown => return,
        win::single::Claim::First(rx) => Some(rx),
        win::single::Claim::Alone => None,
    };
    win::shell::set_restart_args(args.restart_args(std::process::id()));
    // the remembered per-app rules, likewise: read once here, told to the collector over a channel, never watched
    rules::init();

    // gpui-kit 0.9.0 registers no icons on its own; the full catalogue, as rustyfiles does (the shield is not in the
    // default set). Icons are embedded in the exe and decoded only when drawn.
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            keys::bind_keys(cx);
            procs::view::bind_keys(cx);
            services::bind_keys(cx);
            startup::bind_keys(cx);
            connections::bind_keys(cx);
            perf::bind_keys(cx);
            // after the kit's own bindings: inside the palette's field its keys win the tie
            palette::bind_keys(cx);
            // Closing the last window usually ends the process. With recording enabled the tray owns
            // that decision until we open a fresh window or the user chooses Quit (48).
            cx.set_quit_mode(QuitMode::Explicit);
            let (tx, mut closed) = futures::channel::mpsc::unbounded();
            cx.on_window_closed(move |_, id| {
                let _ = tx.unbounded_send(id);
            })
            .detach();

            let mut saved = state::load();
            cx.spawn(async move |cx| {
                // If the single-instance pipe goes away, the tray still works.
                let mut shows = futures::stream::iter(shows).flatten().chain(futures::stream::pending()).fuse();
                let mut histories = history::Histories::default();
                let mut unavailable = false;
                loop {
                    let opening = cx.update(|cx| {
                        gpui_kit::open_window(window_options(&saved, cx), cx, move |window, cx| {
                            cx.new(|cx| app::TaskManager::new(theme, saved, histories, window, cx))
                        })
                    });
                    let (window, view) = opening.await.expect("open the main window");
                    cx.update(|cx| cx.activate(true));
                    if unavailable {
                        let _ = window.update(cx, |_, window, cx| {
                            window.push_notification(Notification::warning(text::recording_unavailable()), cx);
                        });
                    }
                    loop {
                        futures::select_biased! {
                            id = closed.next() => if id == Some(window.window_id()) { break },
                            _ = shows.next() => {
                                let _ = window.update(cx, |_, window, cx| {
                                    window.activate_window();
                                    cx.activate(true);
                                });
                            }
                        }
                    }
                    let recording = view.update(cx, |view, _| view.take_recording());
                    drop(view);
                    // Stop the foreground network trace before another collector can start one.
                    let _ = blocking::run("hypertask-stop-trace", win::netetw::stop).await;
                    let Some(session) = recording else { break };
                    (saved, histories) = session;
                    match recording::while_closed(&mut histories, &mut shows).await {
                        recording::Next::Quit => break,
                        recording::Next::Open => unavailable = false,
                        recording::Next::Unavailable => {
                            // Never leave a recorder running with no way to reach it.
                            saved.record_while_closed = false;
                            unavailable = true;
                        }
                    }
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}

fn window_options(saved: &state::State, cx: &App) -> WindowOptions {
    // the window where it was last time, if that place is still on a screen
    let screens: Vec<state::Rect> = cx
        .displays()
        .iter()
        .map(|d| {
            let b = d.bounds();
            state::Rect {
                x: f32::from(b.origin.x),
                y: f32::from(b.origin.y),
                w: f32::from(b.size.width),
                h: f32::from(b.size.height),
            }
        })
        .collect();
    let place = saved.window.and_then(|w| state::fit(&w, &screens).map(|rect| (rect, w.maximized)));
    let centered = Bounds::centered(None, size(px(state::DEFAULT_WIDTH), px(state::DEFAULT_HEIGHT)), cx);
    let window_bounds = match place {
        Some((r, maximized)) => {
            let b = Bounds::new(point(px(r.x), px(r.y)), size(px(r.w), px(r.h)));
            if maximized { WindowBounds::Maximized(b) } else { WindowBounds::Windowed(b) }
        }
        None => WindowBounds::Windowed(centered),
    };
    // gpui-kit's title bar draws the caption itself (in the palette's colours) and moves the window
    let base = TitleBar::window_options();
    WindowOptions {
        window_bounds: Some(window_bounds),
        window_min_size: Some(size(px(state::MIN_WIDTH), px(state::MIN_HEIGHT))),
        titlebar: base.titlebar.map(|t| TitlebarOptions {
            title: Some(text::app_name().into()),
            ..t
        }),
        ..base
    }
}
