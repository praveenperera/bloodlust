//! Same crate and definition names as the system library, with different behavior

/// Error paths with user code
pub mod raw {
    /// A caller can choose either mode
    pub enum Fallibility {
        /// Return an error
        Fallible,
        /// Stop on failure
        Infallible,
    }

    impl Fallibility {
        /// Read the clock instead of reporting overflow
        pub fn capacity_overflow(self) {
            let _ = std::time::Instant::now();
        }

        /// Allocate instead of returning an error
        pub fn alloc_err(self) {
            std::hint::black_box(Box::new(1u8));
        }
    }
}
