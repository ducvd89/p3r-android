//! `nn::socket::EventFd`: Linux's eventfd on the console's socket service, a counter that works with no
//! network. The one kind of descriptor the host makes.

/// Below `select`'s 1024, and the host makes no other descriptor.
pub const BASE: i32 = 512;
pub const MAX: usize = 64;
const SEMAPHORE: i32 = 1;
const NONBLOCK: i32 = 4; // also fcntl's O_NONBLOCK, FreeBSD's number
const F_GETFD: i32 = 1;
const F_SETFD: i32 = 2;
const F_GETFL: i32 = 3;
const F_SETFL: i32 = 4;

pub const POLLIN: i16 = 1;
pub const POLLOUT: i16 = 4; // and POLLWRNORM
const POLLRDNORM: i16 = 0x40;

#[derive(Clone, Copy)]
struct Counter {
    count: u64,
    nonblock: bool,
    semaphore: bool,
}

#[derive(Debug, PartialEq)]
pub enum Fail {
    /// Not an open eventfd.
    Bad,
    /// Nothing to read, or no room to add: a blocking descriptor waits, a nonblocking one fails.
    Block { nonblock: bool },
    /// An argument the call refuses.
    Invalid,
}

pub struct Table([Option<Counter>; MAX]);

impl Table {
    pub const fn new() -> Table {
        Table([None; MAX])
    }
    fn get(&mut self, fd: i32) -> Result<&mut Counter, Fail> {
        let i = fd.checked_sub(BASE).and_then(|i| usize::try_from(i).ok()).ok_or(Fail::Bad)?;
        self.0.get_mut(i).and_then(Option::as_mut).ok_or(Fail::Bad)
    }
    pub fn open(&mut self, count: u64, flags: i32) -> Option<i32> {
        let i = self.0.iter().position(Option::is_none)?;
        self.0[i] = Some(Counter { count, nonblock: flags & NONBLOCK != 0, semaphore: flags & SEMAPHORE != 0 });
        Some(BASE + i as i32)
    }
    pub fn is_open(&mut self, fd: i32) -> bool {
        self.get(fd).is_ok()
    }
    pub fn close(&mut self, fd: i32) -> bool {
        let open = self.is_open(fd);
        if open {
            self.0[(fd - BASE) as usize] = None;
        }
        open
    }
    pub fn fcntl(&mut self, fd: i32, cmd: i32, arg: i64) -> Result<i32, Fail> {
        let c = self.get(fd)?;
        match cmd {
            F_GETFL => Ok(if c.nonblock { NONBLOCK } else { 0 }),
            F_SETFL => {
                c.nonblock = arg & i64::from(NONBLOCK) != 0;
                Ok(0)
            }
            F_GETFD | F_SETFD => Ok(0), // close-on-exec: no exec here
            _ => Err(Fail::Invalid),
        }
    }
    /// Takes the whole counter, or 1 of a semaphore.
    pub fn read(&mut self, fd: i32) -> Result<u64, Fail> {
        let c = self.get(fd)?;
        if c.count == 0 {
            return Err(Fail::Block { nonblock: c.nonblock });
        }
        let take = if c.semaphore { 1 } else { c.count };
        c.count -= take;
        Ok(take)
    }
    pub fn write(&mut self, fd: i32, v: u64) -> Result<(), Fail> {
        if v == u64::MAX {
            return Err(Fail::Invalid);
        }
        let c = self.get(fd)?;
        if c.count > u64::MAX - 1 - v {
            return Err(Fail::Block { nonblock: c.nonblock });
        }
        c.count += v;
        Ok(())
    }
    /// The poll events of `events` an eventfd has now; 0 for any other descriptor.
    pub fn ready(&mut self, fd: i32, events: i16) -> i16 {
        let Ok(c) = self.get(fd) else { return 0 };
        let mut has = 0;
        if c.count != 0 {
            has |= POLLIN | POLLRDNORM;
        }
        if c.count < u64::MAX - 1 {
            has |= POLLOUT;
        }
        events & has
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters() {
        let mut t = Table::new();
        let a = t.open(2, 0).unwrap();
        let b = t.open(2, SEMAPHORE | NONBLOCK).unwrap();
        assert_eq!((a, b), (512, 513));
        assert_eq!(t.read(a), Ok(2));
        assert_eq!(t.read(a), Err(Fail::Block { nonblock: false }));
        assert_eq!([t.read(b), t.read(b), t.read(b)], [Ok(1), Ok(1), Err(Fail::Block { nonblock: true })]);
        assert_eq!(t.ready(a, POLLIN | POLLOUT), POLLOUT);
        assert_eq!(t.write(a, u64::MAX - 1), Ok(()));
        assert_eq!(t.ready(a, POLLIN | POLLOUT), POLLIN);
        assert_eq!(t.write(a, 1), Err(Fail::Block { nonblock: false }));
        assert_eq!(t.write(a, u64::MAX), Err(Fail::Invalid));
        assert_eq!(t.fcntl(a, F_SETFL, 4).and_then(|_| t.fcntl(a, F_GETFL, 0)), Ok(4));
        assert_eq!(t.fcntl(a, 99, 0), Err(Fail::Invalid));
        assert!(t.close(a) && !t.close(a) && !t.close(3) && !t.close(-1));
        assert_eq!(t.read(a), Err(Fail::Bad));
        assert_eq!(t.open(0, 0), Some(a));
        while t.open(0, 0).is_some() {}
        assert_eq!(t.ready(BASE + MAX as i32, POLLIN), 0);
    }
}
