//! What is below the stack.

/// The longest frame, without its CRC.
pub const FRAME: usize = 1514;

/// Aligned, as the driver copies that faster.
#[repr(align(8))]
pub struct Buffer(pub [u8; FRAME]);

/// What the driver gives the stack. Frames come and go without their CRC.
pub trait Link {
    /// Copies out the oldest frame that has come. Returns its length.
    fn receive(&mut self, frame: &mut [u8; FRAME]) -> Option<usize>;
    /// Returns false if there is no room now.
    fn send(&mut self, frame: &[u8]) -> bool;
}
