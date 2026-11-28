//! Video encoder abstraction. `OpenH264Encoder` is the portable software
//! path; NVENC / QSV / AMF (via FFmpeg or vendor SDKs) are meant to be further
//! implementations of [`VideoEncoder`] taking GPU textures directly.

use std::time::Instant;

use anyhow::Result;
use openh264::{
    OpenH264API,
    encoder::{BitRate, Complexity, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod, RateControlMode, UsageType},
    formats::{BgraSliceU8, YUVBuffer},
};

use crate::capture::Frame;

pub struct Encoded {
    pub data: Vec<u8>,
    pub keyframe: bool,
    pub convert_us: u64,
    pub encode_us: u64,
}

pub trait VideoEncoder: Send {
    fn encode(&mut self, frame: &Frame) -> Result<Encoded>;
    fn force_keyframe(&mut self);
    fn set_bitrate(&mut self, bps: u32);
}

pub struct EncoderSettings {
    pub bitrate_bps: u32,
    pub max_fps: f32,
    pub threads: u16,
}

/// Low-latency software H.264: screen-content real-time mode, constrained
/// baseline (no B-frames), infinite GOP (IDR only on demand), bitrate rate
/// control. OpenH264 only enforces the bitrate when it may skip frames, so an
/// empty `Encoded::data` means "skipped by rate control".
pub struct OpenH264Encoder {
    enc: Encoder,
    yuv: Option<YUVBuffer>,
}

impl OpenH264Encoder {
    pub fn new(s: &EncoderSettings) -> Result<Self> {
        let cfg = EncoderConfig::new()
            .usage_type(UsageType::ScreenContentRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            .bitrate(BitRate::from_bps(s.bitrate_bps))
            .max_frame_rate(FrameRate::from_hz(s.max_fps))
            .skip_frames(true)
            .intra_frame_period(IntraFramePeriod::from_num_frames(0))
            .scene_change_detect(true)
            .adaptive_quantization(false)
            .background_detection(false)
            .complexity(Complexity::Low)
            .num_threads(s.threads);
        Ok(Self { enc: Encoder::with_api_config(OpenH264API::from_source(), cfg)?, yuv: None })
    }
}

impl VideoEncoder for OpenH264Encoder {
    fn encode(&mut self, frame: &Frame) -> Result<Encoded> {
        let t0 = Instant::now();
        let (w, h) = (frame.width as usize, frame.height as usize);
        let yuv = self.yuv.get_or_insert_with(|| YUVBuffer::new(w, h));
        yuv.read_bgra8(BgraSliceU8::new(frame.bgra, (w, h)));
        let t1 = Instant::now();
        let bs = self.enc.encode(yuv)?;
        let keyframe = matches!(bs.frame_type(), FrameType::IDR | FrameType::I);
        let data = bs.to_vec();
        let t2 = Instant::now();
        Ok(Encoded {
            data,
            keyframe,
            convert_us: (t1 - t0).as_micros() as u64,
            encode_us: (t2 - t1).as_micros() as u64,
        })
    }

    fn force_keyframe(&mut self) {
        self.enc.force_intra_frame();
    }

    fn set_bitrate(&mut self, bps: u32) {
        let mut info = openh264_sys2::SBitrateInfo { iLayer: openh264_sys2::SPATIAL_LAYER_ALL, iBitrate: bps as i32 };
        unsafe {
            let api = self.enc.raw_api();
            api.set_option(openh264_sys2::ENCODER_OPTION_BITRATE, (&raw mut info).cast());
        }
    }
}
