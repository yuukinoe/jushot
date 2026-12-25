//! Layout of the main window. All tools are visible at once, without submenus.
use super::icons::icon;
use super::launch::Tool;
use super::library::{Capture, Filter};
use super::settings::{AfterCapture, DELAYS};
use super::{FocusNext, FocusPrevious, MainWindow, Page};
use crate::history::{source_dirs, Kind};
use crate::recording::{AudioMode, EncoderChoice, VideoCodec};
use gpui::{
    div, img, prelude::*, px, rgb, uniform_list, AnyElement, ClickEvent, ClipboardItem, Context, Div,
    ElementId, FontWeight, KeyDownEvent, ObjectFit, Rgba, Role, SharedString, Stateful, Window,
};
use std::ops::Range;

const SIDEBAR: f32 = 212.;
/// Tiling window managers can make the window narrower than its minimum size.
/// The sidebar then shows only icons, and the details move below the grid.
const COMPACT_SIDEBAR: f32 = 54.;
const COMPACT_BELOW: f32 = 860.;
const DETAILS: f32 = 268.;
const DETAILS_BELOW_GRID: f32 = 240.;
const TILE: f32 = 196.;
const TILE_HEIGHT: f32 = 168.;
const GAP: f32 = 12.;

fn background() -> Rgba { rgb(0x17191d) }
fn panel() -> Rgba { rgb(0x1e2126) }
fn raised() -> Rgba { rgb(0x2a2e35) }
fn line() -> Rgba { rgb(0x31353d) }
fn text() -> Rgba { rgb(0xe8eaee) }
fn muted() -> Rgba { rgb(0x9ba1ac) }
fn accent() -> Rgba { rgb(0x6ea8fe) }
fn accent_fill() -> Rgba { rgb(0x2b4a78) }
fn danger() -> Rgba { rgb(0xff8a80) }

type Cx<'a> = Context<'a, MainWindow>;

/// Shared behavior of everything clickable: focus by Tab, Enter and Space.
fn control(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div().id(id).role(Role::Button).aria_label(label).tab_index(0).cursor_pointer()
        .rounded_md().border_1().border_color(gpui::transparent_black())
        .focus_visible(|style| style.border_color(accent()))
}

fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    let label = label.into();
    control(id, label.clone()).px_3().py_1p5().flex().justify_center().bg(raised())
        .hover(|style| style.bg(line())).child(label)
}

struct Tooltip(SharedString);

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().px_2().py_1().rounded_md().bg(raised()).border_1().border_color(line())
            .text_sm().text_color(text()).child(self.0.clone())
    }
}

fn is_compact(window: &Window) -> bool { f32::from(window.viewport_size().width) < COMPACT_BELOW }

fn heading(label: &'static str, compact: bool) -> Div {
    if compact { return div().mx_3().my_2().h(px(1.)).flex_none().bg(line()); }
    div().px_3().pt_4().pb_1().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(muted()).child(label)
}

fn sidebar_item(id: &'static str, icon_name: &'static str, label: &'static str, active: bool, compact: bool) -> Stateful<Div> {
    control(id, label).mx_2().px_2().py(px(5.)).flex().items_center().gap_2p5()
        .when(active, |item| item.bg(accent_fill()))
        .hover(|style| style.bg(if active { accent_fill() } else { raised() }))
        .child(icon(icon_name, 18., if active { text() } else { accent() }))
        .when(!compact, |item| item.child(label))
        .when(compact, |item| item.tooltip(move |_, cx| cx.new(|_| Tooltip(label.into())).into()))
}

/// One row of mutually exclusive choices, all visible.
fn choices<T: Copy + PartialEq + 'static>(
    id: &'static str, options: &[(T, SharedString)], current: T, cx: &mut Cx,
    pick: impl Fn(&mut MainWindow, T, &mut Cx) + Copy + 'static,
) -> Div {
    div().flex().flex_none().gap(px(2.)).p(px(2.)).rounded_lg().bg(background()).children(
        options.iter().enumerate().map(|(index, (value, label))| {
            let (value, active) = (*value, *value == current);
            control((id, index), label.clone()).px_2p5().py(px(3.))
                .text_color(if active { text() } else { muted() })
                .when(active, |item| item.bg(accent_fill()))
                .hover(|style| style.text_color(text()))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| pick(this, value, cx)))
                .child(label.clone())
        }))
}

fn labels<T: Copy>(options: impl IntoIterator<Item = T>, label: impl Fn(T) -> String) -> Vec<(T, SharedString)> {
    options.into_iter().map(|option| (option, label(option).into())).collect()
}

fn delay_label(seconds: u64) -> String { if seconds == 0 { "None".into() } else { format!("{seconds} s") } }

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Cx) -> impl IntoElement {
        let page = match self.page {
            Page::Captures => self.captures_page(window, cx),
            Page::Settings => self.settings_page(cx),
        };
        div().id("root").size_full().flex().bg(background()).text_color(text()).text_sm()
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPrevious, window, cx| window.focus_prev(cx))
            .child(self.sidebar(is_compact(window), cx))
            .child(div().flex_1().min_w_0().h_full().flex().flex_col()
                .when(self.busy, |main| main.child(self.busy_bar(cx)))
                .child(page)
                .children(self.message.clone().map(|(message, is_error)| self.message_bar(message, is_error, cx))))
    }
}

impl MainWindow {
    fn sidebar(&self, compact: bool, cx: &mut Cx) -> impl IntoElement {
        let tool = |tool: Tool, cx: &mut Cx| sidebar_item(tool.icon(), tool.icon(), tool.label(), false, compact)
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.start_tool(tool, window, cx)));
        let folder = |index: usize| source_dirs().into_iter().nth(index);
        div().id("sidebar").w(px(if compact { COMPACT_SIDEBAR } else { SIDEBAR })).h_full().flex_none().flex().flex_col().pb_3()
            .bg(panel()).border_r_1().border_color(line()).overflow_y_scroll()
            .child(heading("CAPTURE", compact))
            .children(Tool::CAPTURE.map(|item| tool(item, cx)))
            .child(heading("TOOLS", compact))
            .child(tool(Tool::ColorPicker, cx))
            .child(sidebar_item("compare", "compare", "Compare images", false, compact)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.compare(cx))))
            .child(heading("LIBRARY", compact))
            .child(sidebar_item("captures", "history", "Captures", self.page == Page::Captures, compact)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_page(Page::Captures, cx))))
            .child(sidebar_item("screenshots-folder", "folder", "Screenshots folder", false, compact)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.open_folder(folder(0), cx))))
            .child(sidebar_item("videos-folder", "video", "Videos folder", false, compact)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.open_folder(folder(1), cx))))
            .child(sidebar_item("settings", "settings", "Settings", self.page == Page::Settings, compact)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_page(Page::Settings, cx))))
    }

    fn busy_bar(&self, cx: &mut Cx) -> impl IntoElement {
        let command = |id: &'static str, label: &'static str, flag: &'static str, cx: &mut Cx| button(id, label)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.run_command(vec![flag.into()], cx)));
        div().flex_none().flex().items_center().gap_2().px_4().py_2().bg(accent_fill())
            // On the left, because the recording control covers the right corner.
            .child(div().pr_2().child("A capture or recording is running"))
            .child(command("pause-recording", "Pause recording", "--pause-recording", cx))
            .child(command("resume-recording", "Resume", "--resume-recording", cx))
            .child(command("stop-recording", "Stop recording", "--stop-recording", cx))
    }

    fn message_bar(&self, message: SharedString, is_error: bool, cx: &mut Cx) -> impl IntoElement {
        div().flex_none().flex().items_center().gap_2().px_4().py_2().bg(panel()).border_t_1().border_color(line())
            .child(div().flex_1().min_w_0().text_color(if is_error { danger() } else { text() }).child(message))
            .child(control("dismiss", "Dismiss").p_1().child(icon("close", 14., muted()))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| { this.message = None; cx.notify(); })))
    }

    fn captures_page(&self, window: &Window, cx: &mut Cx) -> AnyElement {
        let compact = is_compact(window);
        let visible = self.visible();
        let selection = self.selection();
        let details = (!selection.is_empty()).then(|| self.details(&selection, compact, cx));
        let taken = 2. * GAP + if compact { COMPACT_SIDEBAR } else { SIDEBAR }
            + if details.is_some() && !compact { DETAILS } else { 0. };
        let width = f32::from(window.viewport_size().width) - taken;
        let columns = (((width + GAP) / (TILE + GAP)) as usize).max(1);
        let content = if visible.is_empty() {
            self.empty_state().into_any_element()
        } else {
            uniform_list("captures", visible.len().div_ceil(columns),
                cx.processor(move |this, rows: Range<usize>, _, cx| rows.map(|row| {
                    let start = row * columns;
                    let end = (start + columns).min(visible.len());
                    div().h(px(TILE_HEIGHT + GAP)).px(px(GAP)).flex().gap(px(GAP))
                        .children(visible[start..end].iter().map(|capture| this.tile(capture, cx)))
                }).collect::<Vec<_>>()))
                .flex_1().min_h_0().into_any_element()
        };
        div().flex_1().min_h_0().flex().when(compact, |page| page.flex_col())
            .child(div().flex_1().min_w_0().min_h_0().flex().flex_col()
                .child(self.toolbar(window, cx))
                .child(content)
                .child(self.options_bar(cx)))
            .children(details)
            .into_any_element()
    }

    fn toolbar(&self, window: &Window, cx: &mut Cx) -> impl IntoElement {
        let focused = self.search_focus.is_focused(window);
        let empty = self.search.is_empty();
        div().flex_none().flex().items_center().gap_3().p(px(GAP))
            .child(div().id("search").role(Role::SearchInput).aria_label("Search captures by name")
                .track_focus(&self.search_focus)
                .flex_1().min_w(px(90.)).h(px(32.)).px_2().flex().items_center().gap_2().cursor_text()
                .rounded_md().bg(panel()).border_1().border_color(if focused { accent() } else { line() })
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| window.focus(&this.search_focus, cx)))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| this.type_search(event, cx)))
                .child(icon("search", 16., muted()))
                .child(div().min_w_0().flex().items_center()
                    .when(!empty, |field| field.child(div().truncate().child(self.search.clone())))
                    .when(focused, |field| field.child(div().w(px(1.)).h(px(16.)).bg(accent())))
                    .when(empty, |field| field.child(div().text_color(muted()).child("Search captures")))))
            .child(choices("filter", &labels(Filter::ALL, |f| f.label().into()), self.filter, cx,
                |this, filter, cx| { this.filter = filter; cx.notify(); }))
    }

    fn type_search(&mut self, event: &KeyDownEvent, cx: &mut Cx) {
        let key = &event.keystroke;
        let shortcut = key.modifiers.control || key.modifiers.platform;
        match key.key.as_str() {
            "escape" => self.search.clear(),
            "backspace" if shortcut => self.search.clear(),
            "backspace" => { self.search.pop(); }
            "v" if shortcut => if let Some(pasted) = cx.read_from_clipboard().and_then(|item| item.text()) {
                self.search.extend(pasted.chars().filter(|c| !c.is_control()));
            },
            _ if shortcut => return,
            _ => match &key.key_char {
                Some(typed) if !typed.chars().any(char::is_control) => self.search.push_str(typed),
                _ => return,
            },
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn empty_state(&self) -> impl IntoElement {
        let (title, hint) = if !self.loaded {
            ("Loading captures…", "")
        } else if self.captures.is_empty() {
            ("No captures yet", "Pick a tool on the left. Saved screenshots and recordings appear here.")
        } else {
            ("Nothing matches", "Try another name or filter.")
        };
        div().flex_1().flex().flex_col().items_center().justify_center().gap_1()
            .child(div().text_lg().child(title)).child(div().text_color(muted()).child(hint))
    }

    /// The capture options that matter for the next click, always in view.
    fn options_bar(&self, cx: &mut Cx) -> impl IntoElement {
        div().flex_none().flex().flex_wrap().items_center().gap_x_4().gap_y_2().px_4().py_2()
            .bg(panel()).border_t_1().border_color(line())
            .child(div().flex().items_center().gap_2()
                .child(div().text_color(muted()).child("After capture")).child(self.after_capture_choices("after", cx)))
            .child(div().flex().items_center().gap_2()
                .child(div().text_color(muted()).child("Delay")).child(self.delay_choices("delay", cx)))
    }

    fn after_capture_choices(&self, id: &'static str, cx: &mut Cx) -> Div {
        choices(id, &labels(AfterCapture::ALL, |c| c.label().into()), self.settings.after_capture, cx,
            |this, choice, cx| this.change_settings(|settings| settings.after_capture = choice, cx))
    }

    fn delay_choices(&self, id: &'static str, cx: &mut Cx) -> Div {
        choices(id, &labels(DELAYS, delay_label), self.settings.delay, cx,
            |this, delay, cx| this.change_settings(|settings| settings.delay = delay, cx))
    }

    fn picture(&self, capture: &Capture) -> AnyElement {
        match self.thumbnail(capture) {
            Some(thumbnail) => img(thumbnail.image.clone()).size_full().object_fit(ObjectFit::ScaleDown).into_any_element(),
            None => icon(if capture.kind == Kind::Image { "region" } else { "video" }, 28., muted()).into_any_element(),
        }
    }

    fn tile(&self, capture: &Capture, cx: &mut Cx) -> impl IntoElement {
        let selected = self.selected.contains(&capture.path);
        let path = capture.path.clone();
        let badge = match capture.kind { Kind::Image => None, Kind::Video => Some("Video"), Kind::Animation => Some("Animation") };
        control(SharedString::from(path.to_string_lossy().into_owned()), capture.name())
            .w(px(TILE)).h(px(TILE_HEIGHT)).flex_none().flex().flex_col().overflow_hidden()
            .bg(if selected { accent_fill() } else { panel() })
            .border_color(if selected { accent() } else { line() })
            .hover(|style| style.border_color(accent()))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.click_count() == 2 { return cx.open_with_system(&path); }
                let modifiers = event.modifiers();
                this.select(path.clone(), modifiers.control || modifiers.platform || modifiers.shift, cx);
            }))
            .child(div().relative().flex_1().min_h_0().p_1().flex().items_center().justify_center().bg(background())
                .child(self.picture(capture))
                .children(badge.map(|badge| div().absolute().top_1().right_1().px_1p5().rounded_sm()
                    .bg(raised()).text_xs().child(badge))))
            .child(div().flex_none().px_2().py_1().text_xs()
                .child(div().truncate().child(capture.short_name()))
                .child(div().text_color(muted()).child(capture.date())))
    }

    fn details(&self, selection: &[&Capture], compact: bool, cx: &mut Cx) -> impl IntoElement {
        let panel = div().id("details").flex_none().flex().flex_col().gap_2().p_3()
            .bg(panel()).border_color(line()).overflow_y_scroll()
            .map(|panel| if compact {
                panel.w_full().h(px(DETAILS_BELOW_GRID)).border_t_1()
            } else {
                panel.w(px(DETAILS)).h_full().border_l_1()
            });
        let trash = button("trash", "Move to trash").text_color(danger())
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.trash_selected(cx)));
        let [capture] = selection else {
            let comparable = selection.len() == 2 && selection.iter().all(|c| c.kind == Kind::Image);
            return panel
                .child(div().text_lg().child(format!("{} selected", selection.len())))
                .child(if comparable {
                    button("compare-selected", "Compare")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.compare(cx))).into_any_element()
                } else {
                    div().text_color(muted()).child("Select exactly two images to compare them.").into_any_element()
                })
                .child(trash);
        };
        let pixels = self.thumbnail(capture).and_then(|thumbnail| thumbnail.original)
            .map(|(width, height)| format!("{width} × {height} px · ")).unwrap_or_default();
        let path = capture.path.clone();
        let (open, copy, copy_path, reveal) = (path.clone(), path.clone(), path.clone(), path);
        panel
            // Below the grid there is no room for a second, larger picture.
            .when(!compact, |panel| panel.child(div().h(px(160.)).flex_none().flex().items_center().justify_center().rounded_md().bg(background())
                .child(self.picture(capture))))
            .child(div().child(capture.name()))
            .child(div().text_color(muted()).child(format!("{pixels}{}", capture.size())))
            .child(div().text_color(muted()).child(capture.date()))
            .child(button("open", "Open").bg(accent_fill())
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.open_with_system(&open))))
            .when(capture.kind == Kind::Image, |panel| panel.child(button("copy-image", "Copy image")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.copy_image(copy.clone(), cx)))))
            .child(button("copy-path", "Copy file path")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_path.to_string_lossy().into_owned()));
                    this.say("File path copied", false, cx);
                })))
            .child(button("reveal", "Show in folder")
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.reveal_path(&reveal))))
            .child(trash)
            .child(div().pt_1().text_xs().text_color(muted()).child("Ctrl+click a second image to compare the two."))
    }

    fn settings_page(&self, cx: &mut Cx) -> AnyElement {
        let row = |label: &'static str, hint: &'static str, control: Div| div().flex().items_center().gap_4().py_2()
            .child(div().flex_1().min_w_0().child(label)
                .when(!hint.is_empty(), |text| text.child(div().text_xs().text_color(muted()).child(hint))))
            .child(control);
        let title = |label: &'static str| div().pt_4().pb_1().text_lg().child(label);
        let on_off = [(true, "On".into()), (false, "Off".into())];
        let recording = self.recording;
        div().id("settings-page").flex_1().min_h_0().overflow_y_scroll().px_6().pb_6()
            .child(title("Screenshots"))
            .child(row("After capture", "Used for region, all monitors and annotate.", self.after_capture_choices("set-after", cx)))
            .child(row("Delay", "Wait before the screen is captured.", self.delay_choices("set-delay", cx)))
            .child(row("Hide this window while capturing", "It comes back when the capture has ended.",
                choices("hide", &on_off, self.settings.hide_window, cx,
                    |this, hide, cx| this.change_settings(|settings| settings.hide_window = hide, cx))))
            .child(title("Screen recording"))
            .child(row("Audio", "", choices("audio",
                &labels([AudioMode::Off, AudioMode::Microphone, AudioMode::Desktop, AudioMode::Mixed], |a| a.label().into()),
                recording.audio, cx, |this, audio, cx| this.change_recording(|r| r.audio = audio, cx))))
            .child(row("Frame rate", "", choices("fps", &labels([30, 60], |fps| format!("{fps} FPS")),
                recording.fps, cx, |this, fps, cx| this.change_recording(|r| r.fps = fps, cx))))
            .child(row("Codec", "", choices("codec",
                &labels([VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1], |c| c.label().into()),
                recording.codec, cx, |this, codec, cx| this.change_recording(|r| r.codec = codec, cx))))
            .child(row("Encoder", "Auto uses the graphics card when it can.", choices("encoder",
                &labels([EncoderChoice::Auto, EncoderChoice::Cpu, EncoderChoice::Gpu], |e| e.label().into()),
                recording.encoder, cx, |this, encoder, cx| this.change_recording(|r| r.encoder = encoder, cx))))
            .child(row("Countdown", "", choices("countdown", &labels([0u8, 3, 5], |s| delay_label(s.into())),
                recording.countdown, cx, |this, secs, cx| this.change_recording(|r| r.countdown = secs, cx))))
            .child(row("Recording control", "When off, stop with jushot --stop-recording, or open jushot --gui again.",
                choices("indicator", &on_off, recording.show_indicator, cx,
                    |this, show, cx| this.change_recording(|r| r.show_indicator = show, cx))))
            .into_any_element()
    }
}
