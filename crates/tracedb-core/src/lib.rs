pub const SPEC_VERSION: &str = "0.1.0";
pub const SCHEMA_VERSION: &str = "v2.1_ieee1800_hive";
pub const VORTEX_CRATE_VERSION: &str = "0.95.0";

pub mod bitvec4;
pub mod conformance;
pub mod schema;
pub mod writer;

pub use bitvec4::BitVec4;
pub use writer::{
    ChunkIndexRow, EventColumns, Manifest, ModEpochStats, SignalRecord, VortexCompression,
    compute_tick_step,
};
