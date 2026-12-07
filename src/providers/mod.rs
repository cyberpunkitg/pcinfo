//! Providers (stage 8, phase 2, step 3): one interface per component, one implementation
//! per vendor, chosen at start from what [`crate::hw`] found.
//!
//! In Rust an interface is a *trait*: a set of functions a type promises to have.
//! `Box<dyn GpuProvider>` is "some type with the GpuProvider functions"; which type it is
//! (AMD, NVIDIA, other) is decided at run time by a factory function, and the code that
//! uses it does not care. A vendor whose library is missing still gets a provider: it
//! answers with the reason ("not supported", "needs the driver"), the program carries on.

pub mod amd_gpu;
pub mod cpu;
pub mod gpu;
pub mod nvidia_gpu;
