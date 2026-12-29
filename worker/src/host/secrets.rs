//! The secret values of one attempt. They live only here, in the host of that attempt: never
//! in a [`super::Context`], a binding operation, the component cache or any output, and they
//! are overwritten when the attempt drops them.

use std::collections::HashMap;
use std::sync::Arc;

/// Overwrites a value before its memory is released, as far as the language allows: copies
/// that the transport, the canonical ABI or the guest's own memory made are not reached.
pub fn wipe(value: impl Into<Vec<u8>>) {
    let mut bytes = value.into();
    bytes.fill(0);
    std::hint::black_box(&bytes);
}

/// A buffer of worker-owned plaintext that is overwritten when it is dropped, on every path.
/// Growing the vector directly would leave a copy behind: give it its whole capacity first,
/// or grow a byte buffer through [`Scrubbed::append`].
pub(crate) struct Scrubbed<T: Clone + Default + 'static>(pub(crate) Vec<T>);

impl<T: Clone + Default + 'static> std::ops::Deref for Scrubbed<T> {
    type Target = Vec<T>;
    fn deref(&self) -> &Vec<T> {
        &self.0
    }
}

impl<T: Clone + Default + 'static> std::ops::DerefMut for Scrubbed<T> {
    fn deref_mut(&mut self) -> &mut Vec<T> {
        &mut self.0
    }
}

impl<T: Clone + Default + 'static> Drop for Scrubbed<T> {
    fn drop(&mut self) {
        #[cfg(test)]
        observed::record(&self.0);
        self.0.fill(T::default());
        std::hint::black_box(&self.0);
    }
}

impl Scrubbed<u8> {
    /// Appends `bytes`. A buffer that has to grow is overwritten before it is released.
    pub(crate) fn append(&mut self, bytes: &[u8]) {
        self.reserve(bytes.len());
        self.0.extend_from_slice(bytes);
    }

    /// Room for `additional` bytes, so that filling it moves nothing. A buffer that has to
    /// grow is overwritten before it is released.
    pub(crate) fn reserve(&mut self, additional: usize) {
        let needed = self.0.len() + additional;
        if needed > self.0.capacity() {
            let mut grown = Self(Vec::with_capacity(needed.saturating_mul(2)));
            grown.0.extend_from_slice(&self.0);
            std::mem::swap(self, &mut grown);
        }
    }
}

impl std::io::Write for Scrubbed<u8> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.append(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// What the byte buffers of this thread held when they were overwritten, for tests.
#[cfg(test)]
pub(crate) mod observed {
    use std::cell::RefCell;

    thread_local!(static DROPPED: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) });

    pub(super) fn record(buffer: &dyn std::any::Any) {
        if let Some(bytes) = buffer.downcast_ref::<Vec<u8>>() {
            // A buffer that goes with the thread itself has no test left to tell.
            let _ = DROPPED.try_with(|dropped| dropped.borrow_mut().push(bytes.clone()));
        }
    }

    /// The buffers overwritten since the last call.
    pub(crate) fn take() -> Vec<Vec<u8>> {
        DROPPED.with(|dropped| dropped.take())
    }
}

/// Name to value. It prints as a marker.
#[derive(Default)]
pub struct SecretValues(HashMap<String, Arc<String>>);

impl SecretValues {
    pub fn insert(&mut self, name: String, value: String) {
        self.0.insert(name, Arc::new(value));
    }

    pub(crate) fn get(&self, name: &str) -> Option<Arc<String>> {
        self.0.get(name).cloned()
    }

    pub fn values(&self) -> impl Iterator<Item = &str> {
        self.0.values().map(|value| value.as_str())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for SecretValues {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretValues(<redacted>)")
    }
}

impl Drop for SecretValues {
    fn drop(&mut self) {
        for (_, value) in self.0.drain() {
            // The guest's host calls have returned, so this is the last reference.
            if let Some(value) = Arc::into_inner(value) {
                wipe(value);
            }
        }
    }
}
