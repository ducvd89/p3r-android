//! The native half of `tests/JniTest.java`: each wrapper method once.

use p3r_jni::{Env, Object, Thrown, Value};
use std::ffi::c_void;

fn check(env: Env, ok: bool, what: &str) -> Result<(), String> {
    if env.take_exception() {
        return Err(format!("{what}: an exception was left pending"));
    }
    if ok { Ok(()) } else { Err(what.to_string()) }
}

fn run(env: Env, class: Object, text: Object, texts: Object, bytes: Object, numbers: Object, buffer: Object) -> Result<(), String> {
    let [ints, floats, longs] = [0, 1, 2].map(|i| env.element(numbers, i));

    let name = env.string(text).ok_or("string")?;
    check(env, name == "Ünï\u{1F600}\0!", "string")?;
    check(env, env.string(std::ptr::null_mut()).is_none(), "null string")?;
    check(env, env.strings(texts) == ["a", "", "Ünï\u{1F600}"], "strings")?;

    check(env, env.array_length(bytes) == 3 && env.array_length(std::ptr::null_mut()) == 0, "array_length")?;
    check(env, env.bytes(bytes, usize::MAX) == [1, 2, 255] && env.bytes(bytes, 2) == [1, 2], "bytes")?;
    check(env, env.ints(ints, usize::MAX) == [5, -6, 7], "ints")?;
    env.set_ints(ints, &[9, 8]);
    check(env, env.ints(ints, 3) == [9, 8, 7], "set_ints")?;
    check(env, env.floats(floats, 8) == [1.5, -2.0], "floats")?;
    env.set_floats(floats, &[4.0, 5.0, 6.0]);
    env.set_longs(longs, &[i64::MIN, 3]);

    let (p, n) = env.direct_buffer(buffer).ok_or("direct_buffer")?;
    check(env, n == 4, "direct capacity")?;
    // SAFETY: the buffer's four bytes.
    unsafe { p.write(42) };
    check(env, env.direct_buffer(bytes).is_none(), "not a direct buffer")?;

    let echo = env
        .static_method(class, c"echo", c"(Ljava/lang/String;[B[IZIJF)Ljava/lang/String;")
        .ok_or("static_method")?;
    let args = [
        Value::object(env.new_string("Ünï\u{1F600}\0!")),
        Value::object(env.new_bytes("Ünï".as_bytes())),
        Value::object(env.new_ints(&[1, -2])),
        Value::boolean(true),
        Value::int(-3),
        Value::long(1 << 40),
        Value::float(0.5),
    ];
    let said = env.call_static_object(class, echo, &args).map_err(|_| "call_static_object")?;
    let said = env.string(said).ok_or("echo")?;
    check(env, said == "Ünï\u{1F600}\0! Ünï [1, -2] true -3 1099511627776 0.5", &said)?;

    let yes = env.static_method(class, c"yes", c"()Z").ok_or("yes")?;
    check(env, env.call_static_boolean(class, yes, &[]) == Ok(true), "call_static_boolean")?;
    let twice = env.static_method(class, c"twice", c"(I)I").ok_or("twice")?;
    check(env, env.call_static_int(class, twice, &[Value::int(-21)]) == Ok(-42), "call_static_int")?;
    let fail = env.static_method(class, c"fail", c"()V").ok_or("fail")?;
    check(env, env.call_static_void(class, fail, &[]) == Err(Thrown), "a thrown exception")?;
    check(env, env.static_method(class, c"absent", c"()V").is_none(), "a method that is not there")?;
    check(env, env.find_class(c"no/such/Class").is_none(), "a class that is not there")?;

    let string_class = env.find_class(c"java/lang/String").ok_or("find_class")?;
    let kept = env.new_global(string_class);
    env.delete_local(string_class);
    check(env, !kept.is_null(), "new_global")?;

    // a thread of its own: attach, call, detach
    let vm = env.vm().ok_or("vm")?;
    let shared_class = env.new_global(class) as usize;
    let note = env.static_method(class, c"note", c"()V").ok_or("note")? as usize;
    std::thread::spawn(move || {
        let attached = vm.attach(c"jnitest").ok_or("attach")?;
        attached.call_static_void(shared_class as Object, note as *mut c_void, &[]).map_err(|_| "note")
    })
    .join()
    .map_err(|_| "the thread panicked")??;

    let list = env.element(numbers, 3);
    let list_class = env.object_class(list);
    let clear = env.method(list_class, c"clear", c"()V").ok_or("method")?;
    check(env, env.call_void(list, clear, &[]) == Ok(()), "call_void")?;

    let made = env.new_strings(&["a".into(), "Ünï\u{1F600}".into()]);
    check(env, env.strings(made) == ["a", "Ünï\u{1F600}"], "new_strings")?;
    check(env, env.strings(env.new_strings(&[])).is_empty(), "no strings")?;

    let net = env.element(numbers, 4);
    let net_class = env.object_class(net);
    let method = |name: &std::ffi::CStr, signature: &std::ffi::CStr| env.method(net_class, name, signature).ok_or("net method");
    check(env, env.call_int(net, method(c"size", c"(I)I")?, &[Value::int(4)]) == Ok(5), "call_int")?;
    check(
        env,
        env.call_long(net, method(c"total", c"(J)J")?, &[Value::long(1 << 40)]) == Ok((1 << 40) + 1),
        "call_long",
    )?;
    check(env, env.call_boolean(net, method(c"full", c"()Z")?, &[]) == Ok(true), "call_boolean")?;
    let word = env.call_object(net, method(c"word", c"()Ljava/lang/String;")?, &[]).map_err(|_| "call_object")?;
    check(env, env.string(word).as_deref() == Some("net"), "call_object's result")?;
    let thrown = env.call_int(net, method(c"trouble", c"()I")?, &[]).err().ok_or("a thrown trouble")?;
    let trouble = env.find_class(c"JniTest$Trouble").ok_or("Trouble")?;
    let other = env.find_class(c"java/io/IOException").ok_or("IOException")?;
    check(env, env.is_instance(thrown, trouble) && !env.is_instance(thrown, other), "is_instance")?;
    let message = env.method(env.object_class(thrown), c"getMessage", c"()Ljava/lang/String;").ok_or("getMessage")?;
    let why = env.call_object(thrown, message, &[]).map_err(|_| "getMessage")?;
    check(env, env.string(why).as_deref() == Some("Slow"), "the trouble's why")?;

    env.delete_global(kept);
    env.delete_global(shared_class as Object);
    check(env, true, "the end")
}

/// `static native String run(String, String[], byte[], Object[], ByteBuffer)`: "" or what failed.
///
/// # Safety
/// Called by the JVM with the types `JniTest.java` declares.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_JniTest_run(env: *mut c_void, class: Object, text: Object, texts: Object, bytes: Object, numbers: Object, buffer: Object) -> Object {
    let env = Env::from_raw(env);
    env.new_string(&run(env, class, text, texts, bytes, numbers, buffer).err().unwrap_or_default())
}
