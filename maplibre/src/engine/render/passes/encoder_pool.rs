//! Finishes command encoders on threads of their own while the frame records its next passes.
//!
//! wgpu checks and encodes recorded commands when an encoder is finished. That takes longer
//! than recording them, and the passes of a frame do not depend on each other there.
//!
//! Error scopes of wgpu belong to one thread. An error in a pass that was finished here
//! reaches the device's error handler, not a scope that is open on the frame's thread.

#![deny(missing_docs)]

#[cfg(not(target_arch = "wasm32"))]
use std::time::{Duration, Instant};

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
#[cfg(not(target_arch = "wasm32"))]
mod threads;

/// Recording time from which commands are handed over. In frames whose passes all record for
/// less, a new encoder and waking a thread were measured to cost more than they save. The time
/// is an estimate: a cached render bundle records quickly however long it takes to finish.
#[cfg(not(target_arch = "wasm32"))]
const WORTH_HANDING_OVER: Duration = Duration::from_micros(250);

/// The encoders of a frame that are done recording, in the order they are submitted.
pub(crate) struct FinishedPasses {
    #[cfg(not(target_arch = "wasm32"))]
    handed_over: Option<threads::Batch>,
    /// When the encoder in use began to record.
    #[cfg(not(target_arch = "wasm32"))]
    recording_since: Instant,
}

impl FinishedPasses {
    /// No pass yet; the frame's first encoder begins to record now.
    pub(crate) fn new() -> Self {
        Self {
            #[cfg(not(target_arch = "wasm32"))]
            handed_over: None,
            #[cfg(not(target_arch = "wasm32"))]
            recording_since: Instant::now(),
        }
    }

    /// Called after each pass: once enough was recorded in `encoder` to be worth it, has that
    /// finished elsewhere and starts the encoder anew. Otherwise it goes on recording.
    pub(crate) fn pass_recorded(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        #[cfg(not(target_arch = "wasm32"))]
        self.hand_over_after(WORTH_HANDING_OVER, device, encoder);
        #[cfg(target_arch = "wasm32")]
        let _ = (self, device, encoder);
    }

    /// Hands `encoder` over if it has recorded for at least `least`. Without threads to
    /// spare, it goes on recording.
    #[cfg(not(target_arch = "wasm32"))]
    fn hand_over_after(
        &mut self,
        least: Duration,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        if self.recording_since.elapsed() < least {
            return;
        }
        if let Some(pool) = threads::pool() {
            let next = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            let recorded = std::mem::replace(encoder, next);
            self.handed_over
                .get_or_insert_with(threads::Batch::default)
                .add(pool, recorded);
            self.recording_since = Instant::now();
        }
    }

    /// Finishes `last` and waits for the others: every command buffer in recording order.
    pub(crate) fn finish(self, last: wgpu::CommandEncoder) -> Vec<wgpu::CommandBuffer> {
        let last = last.finish();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut buffers = self
                .handed_over
                .map_or_else(Vec::new, threads::Batch::finished);
            buffers.push(last);
            buffers
        }
        #[cfg(target_arch = "wasm32")]
        vec![last]
    }
}
