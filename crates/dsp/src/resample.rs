//! Sample-rate conversion: the polyphase resampler for any rational ratio,
//! on a whole signal ([`polyphase::Resampler`]) or a running one
//! ([`stream::Stream`]), and the 4× oversampler of the nonlinear stages
//! ([`oversampler`]).

pub mod oversampler;
pub mod polyphase;
pub mod stream;
