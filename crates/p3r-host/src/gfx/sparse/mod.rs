//! Sparse residency images: a texture of a sparse virtual pool gets memory only behind the 64 KB tiles
//! the game maps (`vka_sparse.c`). The tile blocks and their slots are [`slots`], one image's tiles are
//! [`layout`], and the binds waiting for the next batch are [`batch`].
//!
//! A bind batch waits for every submission handed to the queue before it, and every later submission
//! waits for it, so the tiles are bound before the copies that fill them and the draws that read them.
//! A batch that fails keeps its binds for the next one. A slot unbound is reused only by a later batch;
//! a tile block is freed once empty and the batch that emptied it has run.

#[allow(dead_code)]
pub mod batch;
#[cfg(all(target_os = "android", not(test)))]
mod live;
#[allow(dead_code)]
pub mod layout;
#[allow(dead_code)]
pub mod slots;