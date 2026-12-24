//! The app's screens the game asks for: the keyboard's input box, the user picker, the controller screen,
//! another program in a new process, and rumble.
//!
//! The guest thread that asks does not enter the VM itself: a thread of its own, attached for the call,
//! makes it while the guest thread waits. Guest threads carry the guest's state in their registers, and
//! one that ended while attached would end the process.

use p3r_jni::{Env, Method, Object, Value, Vm};
use std::ffi::CStr;
use std::sync::OnceLock;

/// A static method found at the start, with a global reference to its class.
#[derive(Clone, Copy)]
struct Target {
    class: usize,
    method: usize,
}

impl Target {
    fn class(self) -> Object {
        self.class as Object
    }

    fn method(self) -> Method {
        self.method as Method
    }
}

struct Screens {
    vm: Vm,
    text_input: Option<Target>,
    user_picker: Option<Target>,
    controllers: Option<Target>,
    execute_program: Option<Target>,
}

static SCREENS: OnceLock<Screens> = OnceLock::new();

/// From the app's thread at the start: only there does a lookup see the app's classes.
pub fn setup(env: Env) {
    let Some(vm) = env.vm() else {
        say!("[RED] no Java VM: the game's screens cancel");
        return;
    };
    let find = |class: &CStr, name: &CStr, signature: &CStr, missing: &str| {
        let target = env.find_class(class).and_then(|k| {
            let method = env.static_method(k, name, signature)?;
            Some(Target { class: env.new_global(k) as usize, method: method as usize })
        });
        if target.is_none() {
            say!("[RED] {missing}");
        }
        target
    };
    let _ = SCREENS.set(Screens {
        vm,
        text_input: find(c"dev/p3r/Applets", c"keyboard", c"([B[B[B[BII)[B", "keyboard: no Applets.keyboard: the applet cancels"),
        user_picker: find(c"dev/p3r/Applets", c"pickUser", c"([B[II)I", "user selector: no Applets.pickUser: the preselected user"),
        controllers: find(c"dev/p3r/Applets", c"controllers", c"(Z)V", "controller applet: no Applets.controllers: it answers at once"),
        execute_program: find(
            c"dev/p3r/PlayActivity",
            c"runProgram",
            c"(I[B)Z",
            "ExecuteProgram: no PlayActivity.runProgram: the game stays in this program",
        ),
    });
}

fn target(pick: impl Fn(&Screens) -> Option<Target>) -> Option<(Vm, Target)> {
    let s = SCREENS.get()?;
    Some((s.vm, pick(s)?))
}

/// Runs `call` on an attached thread of its own and waits for it.
fn on_own_thread<T: Send + 'static>(vm: Vm, name: &'static CStr, call: impl FnOnce(Env) -> Option<T> + Send + 'static) -> Option<T> {
    let thread = std::thread::Builder::new().name(name.to_string_lossy().into_owned()).spawn(move || {
        let Some(env) = vm.attach(name) else {
            say!("[RED] {}: cannot attach to the VM", name.to_string_lossy());
            return None;
        };
        call(*env)
    });
    match thread {
        Ok(t) => t.join().ok().flatten(),
        Err(e) => {
            say!("[RED] {}: cannot start its thread: {e}: cancel", name.to_string_lossy());
            None
        }
    }
}

/// What the input box shows, in the game's UTF-8.
pub struct TextRequest {
    pub title: Vec<u8>,
    pub subtitle: Vec<u8>,
    pub guide: Vec<u8>,
    pub initial: Vec<u8>,
    pub max_chars: i32,
    pub min_chars: i32,
}

pub enum Typed {
    /// There is no input box.
    Unavailable,
    Cancelled,
    Text(Vec<u8>),
}

/// `Applets.keyboard` shows the box and blocks until it is confirmed or cancelled.
pub fn text_input(r: TextRequest) -> Typed {
    let Some((vm, t)) = target(|s| s.text_input) else { return Typed::Unavailable };
    // bytes both ways: the game's text may hold any character
    let text = on_own_thread(vm, c"nxkeyboard", move |env| {
        let args = [
            Value::object(env.new_bytes(&r.title)),
            Value::object(env.new_bytes(&r.subtitle)),
            Value::object(env.new_bytes(&r.guide)),
            Value::object(env.new_bytes(&r.initial)),
            Value::int(r.max_chars),
            Value::int(r.min_chars),
        ];
        let Ok(out) = env.call_static_object(t.class(), t.method(), &args) else {
            say!("[RED] keyboard: Applets.keyboard threw: cancel");
            return None;
        };
        (!out.is_null()).then(|| env.bytes(out, usize::MAX))
    });
    text.map_or(Typed::Cancelled, Typed::Text)
}

/// `Applets.pickUser` shows the picker and blocks: the index picked, -1 cancelled; None without one.
pub fn user_select(names: &[Vec<u8>], offered: &[i32], preselected: i32) -> Option<i32> {
    let (vm, t) = target(|s| s.user_picker)?;
    // one name a line
    let names: Vec<u8> = names.iter().flat_map(|n| n.iter().copied().chain([b'\n'])).collect();
    let offered = offered.to_vec();
    let picked = on_own_thread(vm, c"nxusers", move |env| {
        let args = [Value::object(env.new_bytes(&names)), Value::object(env.new_ints(&offered)), Value::int(preselected)];
        let picked = env.call_static_int(t.class(), t.method(), &args);
        if picked.is_err() {
            say!("[RED] user selector: Applets.pickUser threw: cancel");
        }
        picked.ok()
    });
    Some(picked.unwrap_or(-1))
}

pub fn has_controller_screen() -> bool {
    target(|s| s.controllers).is_some()
}

/// `Applets.controllers` shows or hides the screen and returns at once. False when it could not be told.
pub fn controller_screen(open: bool) -> bool {
    let Some((vm, t)) = target(|s| s.controllers) else { return false };
    on_own_thread(vm, c"nxctrl", move |env| {
        if env.call_static_void(t.class(), t.method(), &[Value::boolean(open)]).is_err() {
            say!("[RED] controller applet: Applets.controllers threw");
        }
        Some(())
    })
    .is_some()
}

pub fn can_execute_program() -> bool {
    target(|s| s.execute_program).is_some()
}

/// `PlayActivity.runProgram` starts the relay that waits for this process to end and then starts the
/// program. True when it took the switch: the exit record says so and the process may end.
pub fn execute_program(index: i32, parameter: &[u8]) -> bool {
    let Some((vm, t)) = target(|s| s.execute_program) else { return false };
    let parameter = parameter.to_vec();
    let taken = on_own_thread(vm, c"nxexecprog", move |env| {
        let bytes = if parameter.is_empty() { std::ptr::null_mut() } else { env.new_bytes(&parameter) };
        env.call_static_boolean(t.class(), t.method(), &[Value::int(index), Value::object(bytes)]).ok()
    });
    if taken != Some(true) {
        return false;
    }
    super::exit_record::stopped();
    std::thread::sleep(std::time::Duration::from_millis(50)); // the log thread copies the last lines
    true
}

/// `listener.onRumble(player, intensity, sharpness)` gets every change of a player's vibration. Once a
/// process; false when it was set already or has no such method.
pub fn rumble_listener(env: Env, listener: Object) -> bool {
    if listener.is_null() || crate::input::launcher::rumble_listening() {
        return false;
    }
    let (Some(vm), Some(method)) = (env.vm(), env.method(env.object_class(listener), c"onRumble", c"(IFF)V")) else {
        return false;
    };
    let (listener, method) = (env.new_global(listener) as usize, method as usize);
    crate::input::launcher::rumble_listen(move || {
        // the rumble thread stays attached for the process's life
        let mut attached = None;
        Box::new(move |player, intensity, sharpness| {
            if attached.is_none() {
                attached = vm.attach(c"dm rumble");
            }
            let Some(env) = &attached else { return };
            let args = [Value::int(player), Value::float(intensity), Value::float(sharpness)];
            let _ = env.call_void(listener as Object, method as Method, &args);
        })
    })
}
