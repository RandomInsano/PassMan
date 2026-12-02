//! # pass_man core
//!
//! Everything the password manager decides, with no hardware access. Time, randomness and storage
//! come from the traits in [`platform`]; each board crate in `boards/` implements them and
//! the tests implement them in memory. There is no heap: every buffer has a compile-time capacity.
#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs, missing_debug_implementations, unreachable_pub)]
// Release builds never panic; checked arithmetic and conversions.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::panic,
    clippy::panic_in_result_fn,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented,
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::float_arithmetic
)]
// No heap at all, and a small stack (limits in clippy.toml).
#![deny(
    clippy::large_stack_arrays,
    clippy::large_stack_frames,
    clippy::std_instead_of_core,
    clippy::std_instead_of_alloc,
    clippy::alloc_instead_of_core
)]
// Readability (thresholds in clippy.toml).
#![deny(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::cognitive_complexity,
    clippy::fn_params_excessive_bools,
    clippy::struct_excessive_bools,
    clippy::wildcard_enum_match_arm,
    clippy::min_ident_chars,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::module_name_repetitions,
    clippy::missing_errors_doc,
    clippy::allow_attributes_without_reason
)]
// Tests run on the host under std and may panic and index freely. Library code is still checked
// without this relaxation by the non-test pass of `cargo clippy --all-targets`.
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::std_instead_of_core,
        clippy::std_instead_of_alloc,
        reason = "tests run under std on the host"
    )
)]

pub mod cards;
pub mod crc32;
pub mod debounce;
pub mod entry_store;
pub mod fixed_vec;
pub mod framebuffer;
pub mod image_transfer;
pub mod keyboard;
pub mod layout;
pub mod log_buffer;
pub mod manual;
pub mod platform;
pub mod quick_menu;
pub mod shell;
pub mod theme;
pub mod vault;
pub mod widgets;

#[cfg(test)]
mod test_frame;
