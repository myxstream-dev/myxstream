//! Secret values whose standard diagnostic representation is always redacted.

use std::fmt;

/// A value that cannot leak through [`fmt::Debug`] and has no display form.
#[derive(Clone, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Secret<T>(T);

impl<T> Secret<T> {
    #[must_use]
    pub const fn new(value: T) -> Self {
        Self(value)
    }

    /// Explicitly exposes the wrapped value to code that needs to use it.
    #[must_use]
    pub const fn expose(&self) -> &T {
        &self.0
    }

    /// Consumes the wrapper and returns the wrapped value.
    #[must_use]
    pub fn into_inner(self) -> T {
        self.0
    }
}

impl<T> fmt::Debug for Secret<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("<redacted>")
    }
}
