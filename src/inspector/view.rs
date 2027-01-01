//! The inspector's face: a header, the actions, and the sections `model::sections` names for the card. It is drawn from
//! card and its optional wait chain report. The report and the drawer (animation, width and drag handle) belong to
//! the Processes view.

use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, Icon, IconName, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::model::{self, Content, Section, Shown};
use crate::app::Device;
use crate::chart::flow::Drawing;
use crate::chart::sparkline::{PathCache, Series, Shape, sparkline};
use crate::look::Look;
use crate::procs::view::{Efficiency, OpenLocation, ProcessesView, SearchOnline, priority_action};
use crate::text;
use crate::win::process::Priority;

/// How many members a group's card lists before "and N more".
pub const MEMBERS_SHOWN: usize = 12;

/// What the panel is drawn from.
pub struct Panel<'a> {
    pub content: &'a Content,
    pub look: &'a Look,
    /// The program's own icon, once it is read.
    pub icon: Option<Arc<RenderImage>>,
    /// The last half minute of CPU and memory, where there is a line to draw.
    pub curves: [Option<Arc<Series>>; 2],
    pub caches: &'a [PathCache; 2],
    pub(crate) analysis: Option<&'a crate::procs::view::Analysis>,
}

fn kv(label: &str, value: impl IntoElement, look: &Look) -> Div {
    h_flex()
        .gap_2()
        .items_start()
        .child(div().w(px(96.)).flex_none().text_color(look.palette.text_secondary).child(label.to_string()))
        .child(div().flex_1().min_w_0().child(value))
}

fn heading(label: &str, look: &Look) -> Div {
    div()
        .pt_3()
        .pb_1()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(look.palette.text_tertiary)
        .child(label.to_string())
}

fn tabular() -> FontFeatures {
    crate::text::tabular_digits()
}

/// The whole card.
pub fn panel(p: Panel, cx: &mut Context<ProcessesView>) -> AnyElement {
    let look = p.look;
    let c = p.content;
    let mut body = v_flex().gap_1().px_3().pb_3();
    for section in model::sections(c) {
        body = match (section, c) {
            (Section::Curves, _) => body.child(curves(&p)),
            (Section::Actions, Content::Process(card)) => body.child(wait_chain(card.key, &p, cx)),
            (Section::Identity, Content::Process(card)) => body.child(identity(card, look)),
            (Section::Resources, Content::Process(card)) => {
                body.child(heading(text::section_resources(), look)).children(
                    model::resources(card).into_iter().map(|(l, v)| kv(l, div().font_features(tabular()).child(v), look)),
                )
            }
            (Section::Totals, Content::Group(g)) => body.child(totals(&g.totals, look)),
            (Section::Totals, Content::Multi(m)) => body.child(totals(&m.totals, look)),
            (Section::Members, Content::Group(g)) => body.child(members(g, look)),
            (Section::Devices, Content::Pc(items)) => body.child(devices(items, look, cx)),
            _ => body,
        };
    }
    v_flex()
        .size_full()
        .child(header(&p, cx))
        .child(actions(c, cx))
        .child(div().h(px(1.)).w_full().flex_none().bg(look.palette.divider))
        .child(div().id("inspector-body").flex_1().min_h_0().overflow_y_scroll().child(body))
        .into_any_element()
}

fn wait_chain(key: crate::snapshot::ProcKey, p: &Panel, cx: &mut Context<ProcessesView>) -> Div {
    use crate::win::wait_chain::{Failure, Node};

    let analysis = p.analysis.filter(|a| a.key == key);
    let reading = analysis.is_some_and(|a| a.answer.is_none());
    let pal = &p.look.palette;
    let mut body = v_flex().gap_1().pt_2().child(
        Button::new("analyze-wait-chain")
            .label(if reading { text::reading() } else { text::analyze_wait() })
            .small()
            .outline()
            .disabled(reading)
            .on_click(cx.listener(move |this, _, _, cx| this.analyze_wait(key, cx))),
    );
    let Some(answer) = analysis.and_then(|a| a.answer.as_ref()) else { return body };
    let note = |s: &'static str| div().text_xs().text_color(pal.text_secondary).child(s);
    let report = match answer {
        Ok(report) => report,
        Err(e) => return body.child(note(text::wait_error(*e))),
    };
    if report.denied {
        body = body.child(note(text::wait_error(Failure::Denied)));
    }
    if report.incomplete {
        body = body.child(note(text::wait_partial()));
    }
    if report.chains.is_empty() && !report.denied && !report.incomplete {
        body = body.child(note(text::wait_none()));
    }
    for (i, chain) in report.chains.iter().enumerate() {
        let mut rows = v_flex().gap_1().p_2().rounded_md().bg(pal.tile_bg).text_xs()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(text::waiting_thread(chain.thread)));
        if chain.cycle {
            rows = rows.child(div().text_color(p.look.metrics.warm).child(text::wait_cycle()));
        }
        if chain.nodes.is_empty() {
            rows = rows.child(note(text::not_available()));
        }
        for (j, node) in chain.nodes.iter().enumerate() {
            let id = i * 32 + j;
            rows = match node {
                Node::Object { kind, name } => {
                    let kind = text::wait_kind(*kind);
                    let label = if name.is_empty() { kind.to_string() } else { format!("{kind} · {name}") };
                    rows.child(div().id(("wait-object", id)).truncate().text_color(pal.text_secondary)
                        .child(label.clone())
                        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx)))
                }
                Node::Thread { pid, tid, jump } => {
                    let label = if *tid == 0 { text::pid_label(*pid) } else { format!("{} · TID {tid}", text::pid_label(*pid)) };
                    if let Some(target) = *jump {
                        rows.child(Button::new(("wait-blocker", id)).small().ghost().label(label)
                            .tooltip(text::show_in_processes())
                            .on_click(cx.listener(move |this, _, window, cx| this.show_blocker(key, target, window, cx))))
                    } else {
                        rows.child(div().child(label))
                    }
                }
            };
        }
        body = body.child(rows);
    }
    body
}

fn header(p: &Panel, cx: &mut Context<ProcessesView>) -> Div {
    let look = p.look;
    let pal = &look.palette;
    let title = model::title(p.content);
    let sub = model::subtitle(p.content);
    let picture = match (&p.icon, p.content) {
        (Some(image), _) => img(image.clone()).size(px(28.)).flex_none().into_any_element(),
        (None, Content::Pc(_)) => Icon::new(IconName::Info).path("icons/gauge.svg").size_6().text_color(pal.text_secondary).flex_none().into_any_element(),
        (None, _) => div().size(px(28.)).flex_none().rounded_md().bg(pal.tile_bg).into_any_element(),
    };
    h_flex()
        .px_3()
        .py_3()
        .gap_2p5()
        .items_center()
        .child(picture)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(div().truncate().text_base().font_weight(FontWeight::SEMIBOLD).text_color(pal.text).child(title))
                .when_some(sub, |el, s| el.child(div().truncate().text_xs().text_color(pal.text_secondary).child(s))),
        )
        .child(
            Button::new("inspector-close")
                .icon(Icon::new(IconName::Close))
                .small()
                .ghost()
                .tooltip(text::close_details())
                .on_click(cx.listener(|this, _, window, cx| this.set_inspector(false, window, cx))),
        )
}

/// CPU and memory of the last half minute, each as a line with its figure.
fn curves(p: &Panel) -> Div {
    let look = p.look;
    let m = &look.metrics;
    let (cpu, mem) = match p.content {
        Content::Process(c) => (c.totals.cpu, c.totals.memory),
        Content::Group(g) => (g.totals.cpu, g.totals.memory),
        _ => (0.0, 0),
    };
    let chart = |i: usize, label: &str, value: String, color: Hsla| {
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .justify_between()
                    .child(div().text_color(look.palette.text_secondary).child(label.to_string()))
                    .child(div().font_features(tabular()).child(value)),
            )
            .child(
                div()
                    .h(px(44.))
                    .w_full()
                    .rounded_md()
                    .overflow_hidden()
                    .bg(look.palette.tile_bg)
                    .child(match p.curves[i].clone() {
                        // still: the line is where the last sample put it, with nothing to flow
                        Some(series) => sparkline(
                            series,
                            color,
                            Drawing { slide: 0.0, snap: false, widest_step: Default::default() },
                            p.caches[i].clone(),
                            Shape::PANEL,
                        )
                        .into_any_element(),
                        None => div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.))
                            .text_color(look.palette.text_tertiary)
                            .child(text::collecting())
                            .into_any_element(),
                    }),
            )
    };
    v_flex()
        .gap_2()
        .pt_1()
        .child(chart(0, text::card_cpu(), crate::format::percent(cpu), m.cpu))
        .child(chart(1, text::card_memory(), crate::format::bytes(mem), m.memory))
}

fn identity(card: &model::ProcessCard, look: &Look) -> Div {
    let pal = &look.palette;
    v_flex().gap_1().child(heading(text::section_identity(), look)).children(model::identity(card).into_iter().map(
        |(field, shown)| {
            let long = matches!(field, model::Field::Path | model::Field::CommandLine);
            let value: AnyElement = match &shown {
                Shown::Text(t) if long => {
                    // a command line wraps where it can and stops at four lines; the whole of it is in the
                    // tooltip and in "Copy details"
                    let full: SharedString = t.clone().into();
                    div()
                        .id(("inspector-field", field as usize))
                        .line_clamp(4)
                        .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
                        .child(t.clone())
                        .into_any_element()
                }
                Shown::Text(t) => div().truncate().child(t.clone()).into_any_element(),
                Shown::Loading => div().text_color(pal.text_tertiary).child(text::reading()).into_any_element(),
                Shown::Unavailable => div().text_color(pal.text_tertiary).child(text::not_available()).into_any_element(),
            };
            kv(field.label(), value, look)
        },
    ))
}

fn totals(t: &model::Totals, look: &Look) -> Div {
    v_flex()
        .gap_1()
        .child(heading(text::section_totals(), look))
        .children(model::totals_lines(t).into_iter().map(|(l, v)| kv(l, div().font_features(tabular()).child(v), look)))
}

fn members(g: &model::GroupCard, look: &Look) -> Div {
    let pal = &look.palette;
    let more = g.members.len().saturating_sub(MEMBERS_SHOWN);
    v_flex()
        .gap_0p5()
        .child(heading(text::section_members(), look))
        .children(g.members.iter().take(MEMBERS_SHOWN).map(|m| {
            h_flex()
                .gap_2()
                .child(div().flex_1().min_w_0().truncate().child(format!("{}  ·  {}", m.name, text::pid_label(m.key.pid))))
                .child(
                    div()
                        .flex_none()
                        .font_features(tabular())
                        .text_color(pal.text_secondary)
                        .child(format!("{}  {}", crate::format::percent(m.cpu), crate::format::bytes(m.memory))),
                )
        }))
        .when(more > 0, |el| el.child(div().text_color(pal.text_tertiary).child(text::more_members(more))))
}

/// The machine, device by device; a click opens the device on the Performance page.
fn devices(items: &[model::PcItem], look: &Look, cx: &mut Context<ProcessesView>) -> Div {
    let pal = &look.palette;
    v_flex().gap_2().pt_2().children(items.iter().enumerate().map(|(i, item)| {
        let device: Device = item.device;
        let tip = text::tile_open_tip(&item.title);
        v_flex()
            .id(("inspector-device", i))
            .gap_0p5()
            .p_2()
            .rounded_md()
            .bg(pal.tile_bg)
            .cursor_pointer()
            .hover(|s| s.bg(pal.tile_hover))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| this.open_device(device, cx)))
            .child(
                h_flex()
                    .justify_between()
                    .items_baseline()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(item.title.clone()))
                    .when_some(item.headline.clone(), |el, h| {
                        el.child(div().font_features(tabular()).text_color(pal.text_secondary).child(h))
                    }),
            )
            .when_some(item.subtitle.clone(), |el, s| el.child(div().truncate().text_xs().text_color(pal.text_secondary).child(s)))
            .children(
                item.lines.iter().map(|l| div().truncate().text_xs().text_color(pal.text_secondary).font_features(tabular()).child(l.clone())),
            )
    }))
}

/// The row of buttons under the header: what the card offers (`model::actions`), as the toolbar's buttons, acting on
/// the same selection.
fn actions(c: &Content, cx: &mut Context<ProcessesView>) -> Div {
    let a = model::actions(c);
    let priority = match c {
        Content::Process(p) => p.priority,
        Content::Group(g) => g.priority,
        _ => None,
    };
    let efficient = match c {
        Content::Process(p) => p.efficiency,
        Content::Group(g) => g.efficiency,
        _ => false,
    };
    let row = h_flex().flex_wrap().gap_1().px_3().pb_2();
    row.when(a.end, |el| {
        el.child(
            Button::new("insp-end")
                .label(text::end())
                .small()
                .danger()
                .on_click(cx.listener(|this, _, window, cx| this.confirm_end(false, window, cx))),
        )
    })
    .when(a.end_tree, |el| {
        el.child(
            Button::new("insp-end-tree")
                .label(text::end_tree())
                .small()
                .outline()
                .on_click(cx.listener(|this, _, window, cx| this.confirm_end(true, window, cx))),
        )
    })
    .when(a.priority, |el| {
        el.child(
            Button::new("insp-priority")
                .label(text::priority())
                .small()
                .ghost()
                .dropdown_caret(true)
                .dropdown_menu(move |menu, _, _| {
                    Priority::ALL.iter().rev().fold(menu, |menu: PopupMenu, p| {
                        menu.menu_with_check(text::priority_name(*p), priority == Some(*p), priority_action(*p))
                    })
                }),
        )
    })
    .when(a.efficiency, |el| {
        el.child(
            Button::new("insp-efficiency")
                .label(text::efficiency_mode())
                .icon(Icon::new(IconName::Info).path("icons/leaf.svg"))
                .small()
                .ghost()
                .selected(efficient)
                .on_click(cx.listener(|this, _, window, cx| this.efficiency(&Efficiency, window, cx))),
        )
    })
    .when(a.open_location, |el| {
        el.child(
            Button::new("insp-location")
                .label(text::open_location())
                .small()
                .ghost()
                .on_click(cx.listener(|this, _, window, cx| this.open_location(&OpenLocation, window, cx))),
        )
    })
    .when(a.search_online, |el| {
        el.child(
            Button::new("insp-search")
                .label(text::search_online())
                .small()
                .ghost()
                .on_click(cx.listener(|this, _, window, cx| this.search_online(&SearchOnline, window, cx))),
        )
    })
    .when(a.copy, |el| {
        el.child(
            Button::new("insp-copy")
                .label(if matches!(c, Content::Pc(_)) { text::copy_specs() } else { text::copy_details() })
                .icon(Icon::new(IconName::Copy))
                .small()
                .ghost()
                .on_click(cx.listener(|this, _, window, cx| this.copy_details(window, cx))),
        )
    })
}
