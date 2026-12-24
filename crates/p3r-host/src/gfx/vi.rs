//! `nn::vi`, the display service: on a real device it opens the display, makes a layer and hands out the
//! native window handle that NVN's window builder takes. The host has no vi service, so it answers with
//! static objects of its own. The one thing it keeps is the frame history ([`history`]), which the game's
//! RHI reads to know which of its frames reached the screen.

pub mod history;

#[cfg(all(target_os = "android", not(test)))]
mod live;
