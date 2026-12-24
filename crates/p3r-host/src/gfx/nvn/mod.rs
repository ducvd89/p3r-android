//! The NVN types the replay shares with the C that is still C: `legacy/dm/gfx/nvn/nvn_obj.h`'s objects
//! and records ([`obj`], [`rec`]) and the draw state of `vka.h` ([`draw_state`]).
//!
//! This layer writes the objects and the replay reads them, so their layouts are the C's and
//! `native/abi_check.c` holds the same numbers as the `const _` blocks here.
//! None of it calls Vulkan, so all of it is built and tested off Android too.
//!
//! The functions the game calls are ported beside them ([`slots`], [`device`], [`pools`], [`code`],
//! [`dpool`], [`texture`], [`sampler`], [`program`], [`sync`], [`queue`], [`commands`], [`state`],
//! [`lifecycle`], [`window`], [`present`]); nothing calls them yet, [`sys`] and [`mtl`] are every call
//! they make outside themselves and [`sub`] the submit lock they share.

pub mod arena;
pub mod binds;
pub mod buffer;
pub mod code;
pub mod commands;
pub mod cmdmem;
pub mod cmdbuf;
pub mod device;
pub mod dpool;
pub mod extra;
pub mod draw_state;
pub mod flush;
pub mod lifecycle;
pub mod mtl;
pub mod obj;
pub mod pace;
pub mod pools;
pub mod present;
pub mod program;
pub mod query;
pub mod queue;
pub mod rec;
pub mod record;
pub mod sampler;
pub mod slots;
pub mod state;
pub mod stats;
pub mod sub;
pub mod sync;
pub mod sys;
pub mod texels;
pub mod texture;
pub mod vpool;
pub mod window;
