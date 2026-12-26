//! Steam Cloud: the connections are made by `dev.p3r.SteamWire`.

use super::caller::Caller;
use super::{optional, text};
use crate::settings::store::Stored;
use crate::settings::table::steam_stay;
use crate::steam::{self, Login, Result, upload};
use crate::wire;
use p3r_jni::{Env, Object, Value};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

impl steam::Net for Caller {
    fn http(&mut self, method: &str, url: &str, headers: &[(String, String)], body: &[u8]) -> Result<Vec<u8>> {
        let env = self.env;
        let lines: Vec<String> = headers.iter().flat_map(|(k, v)| [k.clone(), v.clone()]).collect();
        let args = [env.new_string(method), env.new_string(url), env.new_strings(&lines), env.new_bytes(body)];
        let got = self.data(c"http", c"(Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;[B)[B", &args.map(Value::object));
        self.release(&args);
        got
    }

    fn open(&mut self, host: &str, port: u16) -> Result<()> {
        let host = self.env.new_string(host);
        let done = self.done(c"open", c"(Ljava/lang/String;I)Z", &[Value::object(host), Value::int(port.into())]);
        self.release(&[host]);
        done
    }

    fn write(&mut self, data: &[u8]) -> Result<()> {
        let data = self.env.new_bytes(data);
        let done = self.done(c"write", c"([B)Z", &[Value::object(data)]);
        self.release(&[data]);
        done
    }

    fn read(&mut self) -> Result<Vec<u8>> {
        self.data(c"read", c"()[B", &[])
    }

    fn close(&mut self) {
        self.tell(c"close", c"()V", &[]);
    }

    fn show(&mut self, what: &str, said: &str) {
        let args = [self.env.new_string(what), self.env.new_string(said)];
        self.tell(c"show", c"(Ljava/lang/String;Ljava/lang/String;)V", &args.map(Value::object));
        self.release(&args);
    }

    fn sleep(&mut self, ms: u64) {
        self.tell(c"sleep", c"(J)V", &[Value::long(ms as i64)]);
    }

    fn stopped(&mut self) -> bool {
        self.flag(c"stopped").unwrap_or(true)
    }
}

fn with<T>(env: Env, net: Object, run: impl FnOnce(&mut dyn steam::Net) -> Result<T>) -> Result<T> {
    if net.is_null() {
        return Err("The app's connection is missing".into());
    }
    run(&mut Caller::new(env, net))
}

fn said(r: Result<Vec<String>>) -> String {
    let (first, rest) = r.map_or_else(|why| (if why.starts_with(steam::SIGN_IN_AGAIN) { "signin" } else { "error" }, vec![why]), |v| ("ok", v));
    let all: Vec<&str> = std::iter::once(first).chain(rest.iter().map(String::as_str)).collect();
    wire::record(&all)
}

fn dlc(dir: &str, save: &str, backups: &str) -> String {
    said(upload::dlc(Path::new(dir), Path::new(save), Path::new(backups)).map(|d| match d {
        upload::Dlc::Known => vec!["known".into()],
        upload::Dlc::Unknown(sets, personas) => vec!["unknown".into(), sets.join(", "), personas.to_string()],
        upload::Dlc::Fixed(why) => vec!["fixed".into(), why],
    }))
}

core!(Java_dev_p3r_Core_steamStay(env, stored: Object) -> u8 { steam_stay(&Stored::parse(&text(env, stored))).into() });
core!(Java_dev_p3r_Core_steamSignIn(env, net: Object) -> Object {
    env.new_string(&said(with(env, net, steam::sign_in).map(|l| vec![l.account, l.token])))
});
core!(Java_dev_p3r_Core_steamFetch(env, net: Object, account: Object, token: Object, dir: Object) -> Object {
    let (login, dir) = (Login { account: text(env, account), token: text(env, token) }, text(env, dir));
    env.new_string(&said(with(env, net, |n| upload::fetch(n, &login, Path::new(&dir))).map(|n| vec![n.to_string()])))
});
core!(Java_dev_p3r_Core_steamDlc(env, dir: Object, save: Object, backups: Object) -> Object {
    env.new_string(&dlc(&text(env, dir), &text(env, save), &text(env, backups)))
});
core!(Java_dev_p3r_Core_steamUpload(env, net: Object, account: Object, token: Object, dir: Object, save: Object, slot: i32, leave: u8, backups: Object) -> Object {
    let login = Login { account: text(env, account), token: text(env, token) };
    let [dir, save, backups] = [dir, save, backups].map(|p| text(env, p));
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let slot = u32::try_from(slot).unwrap_or(0);
    let done = with(env, net, |n| upload::run(n, &login, Path::new(&dir), Path::new(&save), slot, leave != 0, Path::new(&backups), now));
    env.new_string(&said(done.map(|copy| vec![copy.unwrap_or_default()])))
});
core!(Java_dev_p3r_Core_steamSignOut(env, net: Object, account: Object, token: Object) -> Object {
    let login = Login { account: text(env, account), token: text(env, token) };
    optional(env, with(env, net, |n| steam::sign_out(n, &login)).err())
});
