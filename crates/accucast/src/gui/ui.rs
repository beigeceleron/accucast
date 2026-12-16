//! The menu, drawn with Dear ImGui (`imgui-rs`) on the main thread: SDL's mouse and keys
//! into it, the menu bar and its windows made from [`Menu`] and what the window knows
//! ([`View`]), and the triangles that makes ([`Overlay`]) handed to the present thread,
//! which draws them over the picture ([`super::vulkan`]).
//!
//! Dear ImGui and its built-in font (ProggyClean) are MIT; the bindings are MIT or Apache-2.0
//! (notices in `NOTICE`).

use super::assign::{Inputs, PadId, Want};
use super::gamepad;
use super::keys;
use super::menu::{AUTO, Action, Form, Menu, Side, Target, VMUS};
use super::session::State;
use crate::encoders::{AudioCodec, Codec, Quality};
use crate::options::{CORES, DRIVES, Options, PORTS, VIDEO_MODES, letter};
use imgui::{Condition, DrawCmd, DrawCmdParams, DrawVert, Key, MouseButton};
use sdl3::event::{Event, WindowEvent};
use sdl3::keyboard::{Mod, Scancode};
use std::time::Instant;

/// The menu's triangles for one frame, in window points (`size` across).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overlay {
    pub size: [f32; 2],
    pub vertices: Vec<DrawVert>,
    pub indices: Vec<u16>,
    pub draws: Vec<Draw>,
}

/// Indices to draw: `count` from `first`, their vertices from `base`, clipped to `clip`
/// (left, top, right, bottom, in points).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Draw {
    pub clip: [f32; 4],
    pub first: u32,
    pub count: u32,
    pub base: i32,
}

/// The font's glyphs, RGBA, for the present thread's texture.
pub struct Atlas {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// What the menu shows besides its own state.
pub struct View<'a> {
    pub state: &'a State,
    /// What the console was last booted with.
    pub running: Option<&'a Options>,
    /// The gamepads plugged in: as the settings name them, and what they call themselves.
    pub gamepads: &'a [(PadId, String)],
    /// What drives each port's controller, as chosen.
    pub inputs: &'a Inputs,
    /// The gamepad driving each port now.
    pub driving: [Option<PadId>; PORTS],
    /// Each port's pad has something pressed or pushed now.
    pub pressed: [bool; PORTS],
    pub fullscreen: bool,
    /// The controllers' input is being written down as a script.
    pub recording: bool,
    /// The hardware encoders that work, by label (`None`: still being looked for).
    pub encoders: Option<&'a Result<Vec<String>, String>>,
    /// The windows open beside this one.
    pub sides: &'a [Side],
}

/// Dear ImGui's state for one window. Each window has its own; Dear ImGui works on one
/// at a time, so a context is made current for a call ([`Ui::with`]) and put away after.
pub struct Ui {
    ctx: Option<imgui::SuspendedContext>,
    last: Instant,
    /// A text field had the keyboard in the last frame.
    typing: bool,
}

/// Held while a context is current: Dear ImGui has one current context in the process.
static CURRENT: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The system clipboard (SDL's) for pasting paths into the form.
struct Clipboard(sdl3::clipboard::ClipboardUtil);

impl imgui::ClipboardBackend for Clipboard {
    fn get(&mut self) -> Option<String> {
        self.0.clipboard_text().ok()
    }
    fn set(&mut self, value: &str) {
        let _ = self.0.set_clipboard_text(value);
    }
}

/// Destroying a context makes it current for a moment: under the lock, like any use.
impl Drop for Ui {
    fn drop(&mut self) {
        let _one = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        self.ctx = None;
    }
}

impl Ui {
    /// The context, its font, and with `clipboard` copy and paste.
    pub fn new(clipboard: Option<sdl3::clipboard::ClipboardUtil>) -> (Self, Atlas) {
        let ctx = {
            let _one = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
            imgui::SuspendedContext::create()
        };
        let mut ui = Self { ctx: Some(ctx), last: Instant::now(), typing: false };
        let atlas = ui.with(|ctx| {
            // No imgui.ini: nothing is written beside the user's files.
            ctx.set_ini_filename(None);
            if let Some(c) = clipboard {
                ctx.set_clipboard_backend(Clipboard(c));
            }
            let fonts = ctx.fonts();
            let t = fonts.build_rgba32_texture();
            let atlas = Atlas { width: t.width, height: t.height, rgba: t.data.to_vec() };
            fonts.tex_id = imgui::TextureId::new(1);
            atlas
        });
        (ui, atlas)
    }

    /// Do `f` with this window's context current.
    fn with<R>(&mut self, f: impl FnOnce(&mut imgui::Context) -> R) -> R {
        let _one = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        let mut ctx = self.ctx.take().expect("the context is put back after each use").activate().expect("no context is current while none holds the lock");
        let r = f(&mut ctx);
        self.ctx = Some(ctx.suspend());
        r
    }

    /// A text field has the keyboard (as of the last frame).
    pub fn typing(&self) -> bool {
        self.typing
    }

    /// SDL's input into Dear ImGui (the main window's only while the menu shows).
    pub fn event(&mut self, e: &Event) {
        self.with(|ctx| Self::input(ctx.io_mut(), e))
    }

    fn input(io: &mut imgui::Io, e: &Event) {
        match e {
            Event::MouseMotion { x, y, .. } => io.add_mouse_pos_event([*x, *y]),
            Event::MouseButtonDown { mouse_btn, .. } | Event::MouseButtonUp { mouse_btn, .. } => {
                let b = match mouse_btn {
                    sdl3::mouse::MouseButton::Left => MouseButton::Left,
                    sdl3::mouse::MouseButton::Right => MouseButton::Right,
                    sdl3::mouse::MouseButton::Middle => MouseButton::Middle,
                    _ => return,
                };
                io.add_mouse_button_event(b, matches!(e, Event::MouseButtonDown { .. }));
            }
            Event::MouseWheel { x, y, .. } => io.add_mouse_wheel_event([*x, *y]),
            Event::Window { win_event: WindowEvent::MouseLeave, .. } => io.add_mouse_pos_event([-f32::MAX, -f32::MAX]),
            Event::TextInput { text, .. } => text.chars().for_each(|c| io.add_input_character(c)),
            Event::KeyDown { scancode: Some(sc), keymod, .. } | Event::KeyUp { scancode: Some(sc), keymod, .. } => {
                let down = matches!(e, Event::KeyDown { .. });
                io.add_key_event(Key::ModCtrl, keymod.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD));
                io.add_key_event(Key::ModShift, keymod.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD));
                io.add_key_event(Key::ModAlt, keymod.intersects(Mod::LALTMOD | Mod::RALTMOD));
                io.add_key_event(Key::ModSuper, keymod.intersects(Mod::LGUIMOD | Mod::RGUIMOD));
                if let Some(k) = key(*sc) {
                    io.add_key_event(k, down);
                }
            }
            _ => {}
        }
    }

    /// One frame of the menu in a window `size` points across with `scale` pixels to the
    /// point: its triangles, and what the user asked for in it.
    pub fn frame(&mut self, size: [f32; 2], scale: [f32; 2], menu: &mut Menu, view: &View) -> (Overlay, Vec<Action>) {
        self.frame_of(size, scale, |ui| {
            let mut actions = Vec::new();
            draw(ui, menu, view, &mut actions);
            actions
        })
    }

    /// One frame of what `draw` draws, in a window `size` points across with `scale`
    /// pixels to the point: its triangles, and what `draw` returned.
    pub fn frame_of<R>(&mut self, size: [f32; 2], scale: [f32; 2], draw: impl FnOnce(&imgui::Ui) -> R) -> (Overlay, R) {
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32().max(1e-4);
        self.last = now;
        let (o, r, typing) = self.with(|ctx| {
            let io = ctx.io_mut();
            io.delta_time = dt;
            io.display_size = size;
            io.display_framebuffer_scale = scale;
            let r = draw(ctx.new_frame());
            let typing = ctx.io().want_text_input;
            (Self::triangles(ctx.render(), size), r, typing)
        });
        self.typing = typing;
        (o, r)
    }

    /// A frame's draw lists as one [`Overlay`].
    fn triangles(dd: &imgui::DrawData, size: [f32; 2]) -> Overlay {
        let mut o = Overlay { size, ..Default::default() };
        let at = dd.display_pos;
        for list in dd.draw_lists() {
            let (base, first) = (o.vertices.len() as i32, o.indices.len() as u32);
            o.vertices.extend_from_slice(list.vtx_buffer());
            o.indices.extend_from_slice(list.idx_buffer());
            for cmd in list.commands() {
                if let DrawCmd::Elements { count, cmd_params: DrawCmdParams { clip_rect: c, vtx_offset, idx_offset, .. } } = cmd {
                    let clip = [c[0] - at[0], c[1] - at[1], c[2] - at[0], c[3] - at[1]];
                    o.draws.push(Draw { clip, first: first + idx_offset as u32, count: count as u32, base: base + vtx_offset as i32 });
                }
            }
        }
        o
    }
}

/// Dear ImGui's key for the keys a text field uses (and its shortcuts).
fn key(sc: Scancode) -> Option<Key> {
    Some(match sc {
        Scancode::Tab => Key::Tab,
        Scancode::Left => Key::LeftArrow,
        Scancode::Right => Key::RightArrow,
        Scancode::Up => Key::UpArrow,
        Scancode::Down => Key::DownArrow,
        Scancode::PageUp => Key::PageUp,
        Scancode::PageDown => Key::PageDown,
        Scancode::Home => Key::Home,
        Scancode::End => Key::End,
        Scancode::Insert => Key::Insert,
        Scancode::Delete => Key::Delete,
        Scancode::Backspace => Key::Backspace,
        Scancode::Space => Key::Space,
        Scancode::Return => Key::Enter,
        Scancode::KpEnter => Key::KeypadEnter,
        Scancode::Escape => Key::Escape,
        Scancode::A => Key::A,
        Scancode::C => Key::C,
        Scancode::V => Key::V,
        Scancode::X => Key::X,
        Scancode::Y => Key::Y,
        Scancode::Z => Key::Z,
        _ => return None,
    })
}

const RED: [f32; 4] = [1.0, 0.45, 0.4, 1.0];
const GREEN: [f32; 4] = [0.35, 0.9, 0.45, 1.0];
const GREY: [f32; 4] = [0.55, 0.55, 0.55, 1.0];

/// The menu bar and whichever of its windows are open.
fn draw(ui: &imgui::Ui, menu: &mut Menu, view: &View, actions: &mut Vec<Action>) {
    let running = view.state.running();
    let paused = matches!(view.state, State::Running { paused: true, .. });
    ui.main_menu_bar(|| {
        ui.menu("Console", || {
            if ui.menu_item_config("Pause").shortcut("P").selected(paused).enabled(running).build() {
                actions.push(Action::Pause(!paused));
            }
            ui.separator();
            if ui.menu_item_config("Quick save state").shortcut("F5").enabled(running).build() {
                actions.push(Action::QuickSave);
            }
            if ui.menu_item_config("Quick load state").shortcut("F8").enabled(running).build() {
                actions.push(Action::QuickLoad);
            }
            if ui.menu_item_config("Save state...").enabled(running).build() {
                actions.push(Action::Browse(Target::SaveState));
            }
            if ui.menu_item_config("Load state...").enabled(running).build() {
                actions.push(Action::Browse(Target::LoadState));
            }
            ui.separator();
            // Each VMU's card, by where the VMU is; with none, the lines greyed.
            let vmus: Vec<usize> = (0..PORTS).filter(|&p| running && view.running.is_some_and(|o| *o.ports[p].plugged_vmu() != crate::options::Vmu::None)).collect();
            for &p in &vmus {
                if ui.menu_item(format!("Save VMU card ({}1)...", letter(p))) {
                    actions.push(Action::Browse(Target::VmuSave(p as u8)));
                }
                if ui.menu_item(format!("Load VMU card ({}1)...", letter(p))) {
                    actions.push(Action::Browse(Target::VmuLoad(p as u8)));
                }
            }
            if vmus.is_empty() {
                ui.menu_item_config("Save VMU card...").enabled(false).build();
                ui.menu_item_config("Load VMU card...").enabled(false).build();
            }
            ui.separator();
            // The player's input as an `--input` script, to the SH-4 cycle.
            if ui.menu_item_config("Record input...").enabled(running && !view.recording).build() {
                actions.push(Action::Browse(Target::InputRecord));
            }
            if ui.menu_item_config("Restart and record input...").enabled(view.running.is_some()).build() {
                actions.push(Action::Browse(Target::InputRecordRestart));
            }
            if ui.menu_item_config("Stop recording input").enabled(running && view.recording).build() {
                actions.push(Action::StopRecording);
            }
            // A recording made so: the console booted as its header says, and played.
            if ui.menu_item("Play input recording...") {
                actions.push(Action::Browse(Target::InputPlay));
            }
            ui.separator();
            if let Some(o) = view.running
                && ui.menu_item("Restart (same settings)")
            {
                actions.push(Action::Boot(o.clone()));
            }
            if ui.menu_item("Settings...") {
                menu.settings = true;
            }
            ui.separator();
            if ui.menu_item("Quit") {
                actions.push(Action::Quit);
            }
        });
        ui.menu("View", || {
            if ui.menu_item_config("Fullscreen").shortcut("F11").selected(view.fullscreen).build() {
                actions.push(Action::Fullscreen(!view.fullscreen));
            }
            ui.menu_with_enabled("Window size", !view.fullscreen, || {
                for (label, s) in [("1x (640x480)", 1.0), ("1.5x (960x720)", 1.5), ("2x (1280x960)", 2.0), ("3x (1920x1440)", 3.0)] {
                    if ui.menu_item(label) {
                        actions.push(Action::Scale(s));
                    }
                }
            });
            if ui.menu_item_config("Hide menu").shortcut("Esc").enabled(running).build() {
                menu.toggle(running);
            }
            ui.separator();
            // Windows of their own beside this one: shown and closed here.
            for side in Side::listed(view.running, view.sides) {
                if ui.menu_item_config(side.label()).selected(view.sides.contains(&side)).build() {
                    actions.push(Action::Side(side));
                }
            }
            if !view.running.is_some_and(|o| o.ports.iter().any(|p| *p.plugged_vmu() != crate::options::Vmu::None)) {
                ui.text_disabled("(no VMU is plugged in)");
            }
        });
        ui.menu("Controllers", || {
            if ui.menu_item("Controllers...") {
                menu.controllers = true;
            }
            if ui.menu_item("Key and gamepad mapping...") {
                menu.mapping = true;
            }
        });
        // The console's state at the right.
        let status = match view.state {
            State::Idle => "no console running".to_string(),
            State::Running { paused: true, .. } => "paused".to_string(),
            State::Running { speed, host, .. } => format!("{}{:.0}% speed (host)   {:.0}% of real time   Esc hides this menu", if view.recording { "recording input   " } else { "" }, host * 100.0, speed * 100.0),
            State::Ended => "the run has ended".to_string(),
            State::Failed(_) => "the console stopped with an error".to_string(),
        };
        let status = match &menu.note {
            Some(n) => format!("{n}   |   {status}"),
            None => status,
        };
        let w = ui.calc_text_size(&status)[0];
        let x = ui.window_size()[0] - w - 12.0;
        if x > ui.cursor_pos()[0] {
            ui.set_cursor_pos([x, ui.cursor_pos()[1]]);
            ui.text_disabled(&status);
        }
    });
    if menu.settings {
        settings(ui, menu, view, actions);
    }
    if menu.controllers {
        controllers(ui, menu, view, actions);
    }
    if menu.mapping {
        let mut open = true;
        ui.window("Key and gamepad mapping").opened(&mut open).always_auto_resize(true).position([40.0, 60.0], Condition::Appearing).build(|| {
            ui.text("Keyboard (by key position; US names)");
            for (key, does) in keys::mapping() {
                ui.text(format!("  {key:<8} {does}"));
            }
            ui.separator();
            ui.text("Gamepad (SDL's standard layout)");
            for (pad, does) in gamepad::MAPPING {
                ui.text(format!("  {pad:<44} {does}"));
            }
            ui.separator();
            ui.text("The window's own: P pause, Esc menu, F11 fullscreen");
        });
        menu.mapping = open;
    }
}

/// How the form differs from the running console's settings, and the button that boots
/// with it: the foot of the settings window and of the Controllers window.
fn boot_row(ui: &imgui::Ui, form: &mut Form, message: &mut Option<String>, view: &View, actions: &mut Vec<Action>) {
    let pending = form.pending(view.running);
    match &pending {
        Err(e) => ui.text_colored(RED, e),
        Ok(_) if view.running.is_none() => ui.text_disabled("No console is running."),
        Ok(c) if c.is_empty() => ui.text_disabled("Same as the console's."),
        Ok(c) => ui.text(format!("Changed: {}.", c.join(", "))),
    }
    let label = if view.running.is_some() { "Restart the console with these" } else { "Boot" };
    ui.disabled(pending.is_err(), || {
        if ui.button(label)
            && let Ok(o) = form.options()
        {
            *message = None;
            actions.push(Action::Boot(o));
        }
    });
    if let Some(r) = view.running {
        ui.same_line();
        if ui.button("Revert to the console's") {
            *form = Form::from(r);
        }
    }
}

/// What the form plugs into the ports, in a line: `A (VMU), C`, or `none`.
pub fn plugged(form: &Form) -> String {
    let ports: Vec<String> = form.ports.iter().enumerate().filter(|(_, p)| p.pad).map(|(i, p)| format!("{}{}", letter(i), if p.vmu != 0 { " (VMU)" } else { "" })).collect();
    if ports.is_empty() { "none".into() } else { ports.join(", ") }
}

/// The choices of gamepad for `port`, each with its label: whichever is free (saying which
/// that is now), none, each gamepad plugged in (saying whose it is, if another port's),
/// and the port's own named one if it is not plugged in.
pub fn gamepad_choices(port: usize, view: &View) -> Vec<(String, Want, String)> {
    let name_of = |id: &PadId| view.gamepads.iter().find(|(p, _)| p == id).map(|(_, n)| n.as_str());
    let auto = match (&view.inputs.want[port], view.driving[port].as_ref().and_then(name_of)) {
        (Want::Auto, Some(n)) => format!("Any free gamepad (now: {n})"),
        _ => "Any free gamepad".to_string(),
    };
    let mut c = vec![(auto, Want::Auto, String::new()), ("No gamepad".to_string(), Want::None, String::new())];
    for (id, name) in view.gamepads {
        // Two of a model are told apart by their place.
        let twin = view.gamepads.iter().filter(|(p, _)| p.guid == id.guid).count() > 1;
        let nth = if twin { format!(" #{}", id.nth + 1) } else { String::new() };
        let other = (0..PORTS).find(|&p| p != port && view.driving[p].as_ref() == Some(id));
        let whose = other.map(|p| format!("  (driving port {})", letter(p))).unwrap_or_default();
        c.push((format!("{name}{nth}{whose}"), Want::This(id.clone()), name.clone()));
    }
    if let Want::This(id) = &view.inputs.want[port]
        && name_of(id).is_none()
    {
        let name = if view.inputs.names[port].is_empty() { "The gamepad chosen" } else { &view.inputs.names[port] };
        c.push((format!("{name}  (not plugged in)"), Want::This(id.clone()), view.inputs.names[port].clone()));
    }
    c
}

/// The Controllers window: what is plugged into each port (the console's side, which takes
/// effect when it boots again) and what drives each controller (the host's, which takes
/// effect at once and is kept).
fn controllers(ui: &imgui::Ui, menu: &mut Menu, view: &View, actions: &mut Vec<Action>) {
    use imgui::{TableColumnFlags, TableColumnSetup, TableFlags};
    let mut open = true;
    let Menu { form, message, moved, mapping, .. } = menu;
    let size = ui.io().display_size;
    ui.window("Controllers").opened(&mut open).always_auto_resize(true).collapsible(false).position([size[0] / 2.0, size[1] / 2.0], Condition::Appearing).position_pivot([0.5, 0.5]).build(|| {
        let column = |name: &'static str, width: f32| {
            let mut c = TableColumnSetup::new(name);
            c.flags = TableColumnFlags::WIDTH_FIXED;
            c.init_width_or_weight = width;
            c
        };
        let columns = [column("Port", 44.0), column("Controller", 112.0), column("Driven by", 372.0), column("VMU in its first slot", 330.0)];
        if let Some(_t) = ui.begin_table_header_with_flags("ports", columns, TableFlags::ROW_BG | TableFlags::BORDERS_INNER_H | TableFlags::PAD_OUTER_X) {
            for port in 0..PORTS {
                let _id = ui.push_id_usize(port);
                let p = &mut form.ports[port];
                ui.table_next_row();
                ui.table_next_column();
                // The port's letter, and a light that is on while its pad has anything
                // pressed: which gamepad is whose, at a press.
                ui.align_text_to_frame_padding();
                ui.text(format!(" {}", letter(port)));
                ui.same_line();
                let at = ui.cursor_screen_pos();
                let h = ui.frame_height();
                let centre = [at[0] + 6.0, at[1] + h / 2.0];
                let draw = ui.get_window_draw_list();
                if view.pressed[port] {
                    draw.add_circle(centre, 5.0, GREEN).filled(true).build();
                } else {
                    draw.add_circle(centre, 5.0, GREY).build();
                }
                ui.dummy([12.0, h]);
                ui.table_next_column();
                ui.checkbox("##pad", &mut p.pad);
                ui.same_line();
                ui.text_disabled(if p.pad { "plugged in" } else { "none" });
                ui.table_next_column();
                // (What drives the controller the form plugs in: with none, nothing to say.)
                ui.disabled(!p.pad, || {
                    let mut keyboard = view.inputs.keyboard == Some(port);
                    if ui.checkbox("Keyboard", &mut keyboard) {
                        let mut i = view.inputs.clone();
                        i.set_keyboard(port, keyboard);
                        actions.push(Action::Input(i));
                    }
                    ui.same_line();
                    let choices = gamepad_choices(port, view);
                    let now = choices.iter().rposition(|(_, w, _)| *w == view.inputs.want[port]).unwrap_or(0);
                    ui.set_next_item_width(260.0);
                    if let Some(_c) = ui.begin_combo("##gamepad", &choices[now].0) {
                        for (n, (label, want, name)) in choices.iter().enumerate() {
                            if ui.selectable_config(format!("{label}##{n}")).selected(n == now).build() && n != now {
                                let mut i = view.inputs.clone();
                                *moved = i.choose(port, want.clone(), name).map(|from| format!("{name} was port {}'s: it drives port {} now, and port {} takes any free gamepad.", letter(from), letter(port), letter(from)));
                                actions.push(Action::Input(i));
                            }
                        }
                    }
                });
                ui.table_next_column();
                ui.disabled(!p.pad, || {
                    ui.set_next_item_width(200.0);
                    ui.combo_simple_string("##vmu", &mut p.vmu, &VMUS);
                    if p.vmu == 2 {
                        ui.set_next_item_width(240.0);
                        ui.input_text("##card", &mut p.vmu_path).hint("the card's image file").build();
                        ui.same_line();
                        if ui.button("File...") {
                            actions.push(Action::Browse(Target::Vmu(port as u8)));
                        }
                        let path = p.vmu_path.trim();
                        if !path.is_empty() && !std::path::Path::new(path).exists() {
                            ui.text_disabled("no such file yet: a new card, saved there");
                        }
                    }
                });
            }
        }
        if let Some(m) = moved.as_deref() {
            ui.text_wrapped(m);
        }
        if view.gamepads.is_empty() {
            ui.text_disabled("No gamepad is plugged in.");
        }
        ui.text_disabled("Who drives a controller changes at once. What is plugged in changes when the console boots again.");
        let mut background = view.inputs.background;
        if ui.checkbox("Gamepads work while another program has the focus", &mut background) {
            let mut i = view.inputs.clone();
            i.background = background;
            actions.push(Action::Input(i));
        }
        ui.same_line();
        if ui.button("Key and gamepad mapping...") {
            *mapping = true;
        }
        ui.separator();
        boot_row(ui, form, message, view, actions);
    });
    menu.controllers = open;
    if !open {
        menu.moved = None;
    }
}

/// The settings window: what the console boots with next.
fn settings(ui: &imgui::Ui, menu: &mut Menu, view: &View, actions: &mut Vec<Action>) {
    let mut open = true;
    let Menu { form, message, controllers, .. } = menu;
    ui.window("Console settings").opened(&mut open).always_auto_resize(true).collapsible(false).position([20.0, 40.0], Condition::Appearing).build(|| {
        ui.text_disabled("These take effect when the console boots again (it restarts).");
        ui.separator();
        file(ui, "Disc", &mut form.disc, Some(Target::Disc), actions);
        ui.same_line();
        if ui.button("Folder...") {
            actions.push(Action::Browse(Target::DiscFolder));
        }
        ui.same_line();
        if ui.button("No disc") {
            form.disc.clear();
        }
        if form.disc.trim().is_empty() {
            ui.text_disabled("      no disc: the boot ROM shows its own menu");
        }
        file(ui, "Boot ROM", &mut form.bios, Some(Target::Bios), actions);
        file(ui, "Flash", &mut form.flash, Some(Target::Flash), actions);
        ui.set_next_item_width(160.0);
        ui.combo_simple_string("Drive timing", &mut form.drive, &DRIVES);
        ui.set_next_item_width(160.0);
        ui.combo_simple_string("CPU core", &mut form.core, &CORES);
        ui.checkbox("Fixed clock at power-on (Unix seconds)", &mut form.fixed_clock);
        if form.fixed_clock {
            ui.same_line();
            ui.set_next_item_width(140.0);
            ui.input_text("##clock", &mut form.clock).build();
        }
        ui.checkbox("Save flash changes (settings, date) to the flash file", &mut form.save_flash);
        // What is plugged into the ports, in a line; the Controllers window changes it.
        ui.align_text_to_frame_padding();
        ui.text(format!("Controllers: {}", plugged(form)));
        ui.same_line();
        if ui.button("Controllers...") {
            *controllers = true;
        }
        ui.checkbox("Broadband Adapter, at host address", &mut form.bba);
        if form.bba {
            ui.same_line();
            ui.set_next_item_width(140.0);
            ui.input_text("##net", &mut form.net).build();
        }
        ui.checkbox("Record from power-on", &mut form.record);
        if form.record {
            file(ui, "Video", &mut form.video, Some(Target::Video), actions);
            ui.checkbox("with the border", &mut form.border);
            ui.same_line();
            ui.set_next_item_width(100.0);
            ui.input_text("size (WxH, empty: default)", &mut form.size).build();
            recording(ui, form, view.encoders);
        }
        ui.separator();
        boot_row(ui, form, message, view, actions);
        if let Some(m) = message.as_deref() {
            // Wrapped within the form's width (the window sizes itself to its contents).
            let _wrap = ui.push_text_wrap_pos_with_pos(700.0);
            ui.text_colored(RED, m);
        }
    });
    menu.settings = open;
}

/// A file's field: its label, the path, and a button for a dialog; "(not found)" when the
/// path names nothing (a video is written, so it need not exist).
/// How the recording is encoded: its mode, a direct one's encoder, codec, quality and
/// scale (only the encoders that work here), and the sound's codec.
fn recording(ui: &imgui::Ui, form: &mut Form, encoders: Option<&Result<Vec<String>, String>>) {
    ui.set_next_item_width(160.0);
    ui.combo_simple_string("Encoding", &mut form.video_mode, &VIDEO_MODES);
    match form.video_mode {
        0 => ui.text_disabled("      H.264 in software at the canvas's size"),
        1 => ui.text_disabled("      every pixel kept, at the canvas's size: to edit or encode again"),
        _ => match encoders {
            None => ui.text_disabled("      looking for hardware encoders..."),
            Some(Err(e)) => ui.text_colored(RED, format!("no hardware encoders: {e}")),
            Some(Ok(list)) if list.is_empty() => ui.text_colored(RED, "no hardware encoder works here (accucast video-probe says why): record lossless instead"),
            Some(Ok(list)) => {
                let mut choices = vec![AUTO.to_string()];
                choices.extend(list.iter().cloned());
                // An encoder from the command line that is not here stays, to be refused at boot.
                if !choices.contains(&form.encoder) {
                    choices.push(form.encoder.clone());
                }
                let mut at = choices.iter().position(|c| *c == form.encoder).unwrap_or(0);
                ui.set_next_item_width(260.0);
                if ui.combo_simple_string("Encoder", &mut at, &choices) {
                    form.encoder = choices[at].clone();
                }
                if form.encoder == AUTO {
                    let codecs: Vec<&str> = Codec::ALL.iter().map(|c| c.name()).collect();
                    ui.set_next_item_width(160.0);
                    ui.combo_simple_string("Codec", &mut form.codec, &codecs);
                }
                ui.set_next_item_width(160.0);
                ui.combo_simple_string("Quality", &mut form.quality, &Quality::ALL.map(|q| format!("{q:?}").to_lowercase()));
                ui.set_next_item_width(160.0);
                ui.slider("Scale (nearest neighbour)", 1, 4, &mut form.scale);
                ui.text_disabled("      x3: 640x480 becomes 1920x1440, which video sites show at 60 frames a second");
            }
        },
    }
    let mut sounds = vec![format!("the mode's ({})", if form.video_mode == 1 { "flac" } else { "aac" })];
    sounds.extend(AudioCodec::ALL.map(|a| format!("{a:?}").to_lowercase()));
    ui.set_next_item_width(160.0);
    ui.combo_simple_string("Sound", &mut form.sound, &sounds);
}

fn file(ui: &imgui::Ui, label: &str, path: &mut String, browse: Option<Target>, actions: &mut Vec<Action>) {
    let _id = ui.push_id(label);
    ui.align_text_to_frame_padding();
    ui.text(label);
    ui.same_line_with_pos(80.0);
    ui.set_next_item_width(420.0);
    ui.input_text("##path", path).build();
    if let Some(t) = browse {
        ui.same_line();
        if ui.button(if t == Target::Video { "Save as..." } else { "File..." }) {
            actions.push(Action::Browse(t));
        }
    }
    if browse != Some(Target::Video) && !path.trim().is_empty() && !std::path::Path::new(path.trim()).exists() {
        ui.same_line();
        ui.text_colored(RED, "(not found)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view<'a>(state: &'a State, running: Option<&'a Options>) -> View<'a> {
        static INPUTS: std::sync::LazyLock<Inputs> = std::sync::LazyLock::new(|| Inputs::from_host(&Default::default()));
        View { state, running, gamepads: &[], inputs: &INPUTS, driving: Default::default(), pressed: [false; PORTS], fullscreen: false, recording: false, encoders: None, sides: &[] }
    }

    /// While the controllers' input is being recorded the bar says so.
    #[test]
    fn the_bar_says_input_is_recorded() {
        let (mut ui, _) = Ui::new(None);
        let o = Options::no_disc("ref");
        let mut menu = Menu::new(&o, true);
        let state = State::Running { paused: false, speed: 1.0, host: 1.0 };
        let mut drawn = |recording| {
            let v = View { recording, ..view(&state, Some(&o)) };
            ui.frame([960.0, 720.0], [1.0, 1.0], &mut menu, &v);
            let (overlay, actions) = ui.frame([960.0, 720.0], [1.0, 1.0], &mut menu, &v);
            assert!(actions.is_empty());
            overlay.indices.len()
        };
        let (plain, recording) = (drawn(false), drawn(true));
        // "recording input   ": 14 letters more, two triangles each.
        assert_eq!(recording, plain + 14 * 6);
    }

    /// What is plugged in, in the settings window's line.
    #[test]
    fn the_ports_in_a_line() {
        let mut o = Options::no_disc("ref");
        o.ports = crate::options::first_ports(0, crate::options::Vmu::Blank);
        // (A's VMU with no controller is not plugged in.)
        assert_eq!(plugged(&Form::from(&o)), "none");
        o.ports[0].pad = true;
        o.ports[2].pad = true;
        assert_eq!(plugged(&Form::from(&o)), "A (VMU), C");
    }

    /// A port's choices of gamepad say which is free, whose each one is, and keep a named
    /// one that is not plugged in.
    #[test]
    fn a_ports_choices_of_gamepad() {
        let pad = |guid: &str, nth| PadId { guid: guid.into(), nth };
        let state = State::Idle;
        let gamepads = [(pad("x", 0), "X Pad".to_string()), (pad("p", 0), "P Pad".to_string()), (pad("x", 1), "X Pad".to_string())];
        let mut inputs = Inputs::from_host(&Default::default());
        inputs.choose(1, Want::This(pad("x", 1)), "X Pad");
        inputs.choose(2, Want::This(pad("gone", 0)), "Old Pad");
        inputs.choose(3, Want::This(pad("gone", 3)), "");
        let v = View { gamepads: &gamepads, inputs: &inputs, driving: [Some(pad("x", 0)), Some(pad("x", 1)), None, None], ..view(&state, None) };
        let labels = |port| gamepad_choices(port, &v).into_iter().map(|(l, ..)| l).collect::<Vec<_>>();
        assert_eq!(labels(0), ["Any free gamepad (now: X Pad)", "No gamepad", "X Pad #1", "P Pad", "X Pad #2  (driving port B)"]);
        assert_eq!(labels(1), ["Any free gamepad", "No gamepad", "X Pad #1  (driving port A)", "P Pad", "X Pad #2"]);
        assert_eq!(labels(2)[5], "Old Pad  (not plugged in)");
        assert_eq!(labels(3)[5], "The gamepad chosen  (not plugged in)");
        let c = gamepad_choices(1, &v);
        assert_eq!((&c[0].1, &c[1].1, &c[4].1, c[4].2.as_str()), (&Want::Auto, &Want::None, &Want::This(pad("x", 1)), "X Pad"));
        assert_eq!(gamepad_choices(2, &v)[5].1, Want::This(pad("gone", 0)));
    }

    /// The Controllers window draws, with and without a console, asking nothing of the
    /// window without input; its rows are there for each port.
    #[test]
    fn the_controllers_window_draws() {
        let (mut ui, _) = Ui::new(None);
        let mut o = Options::no_disc("ref");
        o.ports[2] = crate::options::Port { pad: true, vmu: crate::options::Vmu::Card("/nowhere/c.vmu".into()) };
        let state = State::Idle;
        let mut size = |controllers: bool, running: Option<&Options>, pressed| {
            let mut menu = Menu::new(&o, true);
            menu.controllers = controllers;
            let v = View { pressed, ..view(&state, running) };
            ui.frame([1280.0, 900.0], [1.0, 1.0], &mut menu, &v);
            let (overlay, actions) = ui.frame([1280.0, 900.0], [1.0, 1.0], &mut menu, &v);
            assert!(actions.is_empty());
            assert!(menu.controllers == controllers);
            overlay.indices.len()
        };
        let (closed, open) = (size(false, Some(&o), [false; PORTS]), size(true, Some(&o), [false; PORTS]));
        assert!(open > closed + 1000, "{open} {closed}");
        // A port's light on: a filled circle in place of a ring, so other triangles.
        assert_ne!(size(true, Some(&o), [true, false, false, false]), open);
        // With no console: "No console is running." in place of "Same as the console's.",
        // and no button to go back to its settings.
        assert_ne!(size(true, None, [false; PORTS]), open);
    }

    /// A frame: the menu bar is drawn, all its triangles index vertices there are, and
    /// nothing is asked of the window without input.
    #[test]
    fn a_frame_draws_the_menu() {
        let (mut ui, atlas) = Ui::new(None);
        assert_eq!(atlas.rgba.len(), (atlas.width * atlas.height * 4) as usize);
        let o = Options::no_disc("ref");
        let mut menu = Menu::new(&o, false);
        let state = State::Idle;
        let (overlay, actions) = ui.frame([960.0, 720.0], [1.0, 1.0], &mut menu, &view(&state, None));
        assert!(actions.is_empty());
        assert!(!overlay.draws.is_empty());
        for d in &overlay.draws {
            for &i in &overlay.indices[d.first as usize..(d.first + d.count) as usize] {
                assert!(((d.base + i as i32) as usize) < overlay.vertices.len());
            }
        }
        // Once laid out (a window sizes itself in its first frame), the same state gives the
        // same triangles, so an unchanged menu is not drawn again.
        let (settled, _) = ui.frame([960.0, 720.0], [1.0, 1.0], &mut menu, &view(&state, None));
        let (again, _) = ui.frame([960.0, 720.0], [1.0, 1.0], &mut menu, &view(&state, None));
        assert_eq!(settled, again);
        // The settings window is open (nothing is running): more than the bar alone.
        menu.settings = false;
        let (bar, _) = ui.frame([960.0, 720.0], [1.0, 1.0], &mut menu, &view(&state, None));
        assert!(bar.indices.len() < settled.indices.len());
    }

    /// A direct recording's controls draw in every state of the encoder search, and only
    /// with encoders found are the encoder, codec, quality and scale shown.
    #[test]
    fn direct_recording_controls() {
        let (mut ui, _) = Ui::new(None);
        let o = Options::no_disc("ref");
        let mut menu = Menu::new(&o, false);
        menu.form.record = true;
        menu.form.video_mode = 2;
        let state = State::Idle;
        let found = Ok(vec!["h264_vaapi:/dev/dri/renderD128".to_string(), "av1_qsv".to_string()]);
        let none = Ok(vec![]);
        let failed = Err("running ffmpeg: not found".to_string());
        let mut sizes = Vec::new();
        for encoders in [None, Some(&failed), Some(&none), Some(&found)] {
            let v = View { encoders, ..view(&state, None) };
            // The first frame lays the window out.
            ui.frame([960.0, 720.0], [1.0, 1.0], &mut menu, &v);
            let (overlay, actions) = ui.frame([960.0, 720.0], [1.0, 1.0], &mut menu, &v);
            assert!(actions.is_empty());
            sizes.push(overlay.indices.len());
        }
        assert!(sizes[3] > sizes[2] && sizes[3] > sizes[0], "{sizes:?}");
    }

    /// Clicking the menu bar's "Console" and then its "Pause" asks for a pause.
    #[test]
    fn clicking_pause() {
        let (mut ui, _) = Ui::new(None);
        let o = Options::no_disc("ref");
        let mut menu = Menu::new(&o, true);
        let state = State::Running { paused: false, speed: 1.0, host: 1.0 };
        let v = view(&state, Some(&o));
        let mut frame = |ui: &mut Ui, at: Option<[f32; 2]>, down: bool| {
            if let Some(p) = at {
                ui.with(|c| c.io_mut().add_mouse_pos_event(p));
            }
            ui.with(|c| c.io_mut().add_mouse_button_event(MouseButton::Left, down));
            ui.frame([960.0, 720.0], [1.0, 1.0], &mut menu, &v).1
        };
        // "Console" is the bar's first item; "Pause" the first in its menu, a line below.
        frame(&mut ui, Some([20.0, 8.0]), false);
        frame(&mut ui, None, true);
        frame(&mut ui, None, false);
        frame(&mut ui, Some([30.0, 30.0]), false);
        let mut got = frame(&mut ui, None, true);
        got.extend(frame(&mut ui, None, false));
        assert_eq!(got, [Action::Pause(true)]);
    }
}
