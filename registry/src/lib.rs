//! Draupnir's validator registry.
//!
//! Two modules, both from the game design document (GDD):
//!
//! - [`handoff`]: the chain of keys a client follows from the first block. Each key ceremony ends
//!   a term; the old term's threshold key signs the new key, the new set and the height at which
//!   it takes over, and a quorum of the new set signs the same message (GDD 10.4, "A handoff").
//! - [`registry`]: who holds a place. The stages, the bench, admission and tenure by vote, the
//!   weekly lot, removal by rule, and when a key ceremony is due (GDD 10.3 and 10.4; Validators,
//!   section 6.1).
//!
//! Everything here is consensus state: ordered maps, integers, canonical bytes, no clock and no
//! randomness.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod handoff;
pub mod registry;
mod wire;

#[cfg(test)]
mod handoff_tests;
#[cfg(test)]
mod registry_props;
#[cfg(test)]
mod registry_tests;

pub use handoff::{Handoff, HandoffError, KeyChain, OperatorId};
pub use registry::{
    Ctx, Event, Holder, Input, Kind, Motion, MotionState, Operator, OperatorInfo, Outcome, Pending,
    Plan, Reason, Refusal, Registry, Removal, Rules, Stage, StageRule, Status, Term, Unready,
    MAX_CONSECUTIVE_VOID_CEREMONIES,
};
