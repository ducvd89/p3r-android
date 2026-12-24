//! `AstBlockVisitor`: the C#'s iterator and its two events, as one stream in the C#'s order. The next statement is taken before a
//! statement is handed out, so the caller may remove or replace it, as in the C#.

use super::{Ast, AstId};
use crate::types::AstBlockType;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visit {
    /// `BlockEntered`.
    Entered(AstId),
    /// `BlockLeft`.
    Left(AstId),
    /// `yield return`.
    Node(AstId),
}

/// Where the C#'s loops stand.
#[derive(Clone, Copy)]
enum State {
    Start,
    Descend,
    Up,
    // The C# looks for what follows a block only after its `BlockLeft` handler.
    Leaving,
}

pub struct AstBlockVisitor {
    /// `Block`: the one the visit is in.
    pub block: AstId,
    node: Option<AstId>,
    state: State,
}

impl AstBlockVisitor {
    pub fn new(main_block: AstId) -> Self {
        Self {
            block: main_block,
            node: None,
            state: State::Start,
        }
    }

    pub fn next(&mut self, ast: &Ast) -> Option<Visit> {
        loop {
            match self.state {
                State::Start => {
                    self.node = ast.first(self.block);
                    // `while (node != null)`: an empty main block ends at once.
                    self.node?;
                    self.state = State::Descend;
                }
                State::Descend => {
                    let Some(node) = self.node else {
                        self.state = State::Up;
                        continue;
                    };
                    if ast.as_block(node).is_some() {
                        self.block = node;
                        self.node = ast.first(node);
                        return Some(Visit::Entered(node));
                    }
                    self.node = ast.next(node);
                    self.state = State::Up;
                    return Some(Visit::Node(node));
                }
                State::Up => {
                    if self.node.is_some() {
                        self.state = State::Descend;
                    } else if ast.block_kind(self.block) == Some(AstBlockType::Main) {
                        return None;
                    } else {
                        self.state = State::Leaving;
                        return Some(Visit::Left(self.block));
                    }
                }
                State::Leaving => {
                    self.node = ast.next(self.block);
                    self.block = ast[self.block].parent()?;
                    self.state = State::Up;
                }
            }
        }
    }
}
