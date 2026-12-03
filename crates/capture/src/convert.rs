use crate::Gpu;
use std::mem::ManuallyDrop;
use windows::{
    Win32::{
        Foundation::RECT,
        Graphics::{
            Direct3D11::*,
            Dxgi::Common::{
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709, DXGI_RATIONAL,
            },
        },
    },
    core::{Interface, Result},
};

/// Scales BGRA and converts it to BT.709 limited-range NV12 on the GPU's video processor.
pub struct Converter {
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext1,
    context: ID3D11DeviceContext,
    output: (u32, u32),
    fps: u32,
    stage: Option<Stage>,
}

/// Where a picture goes in the video: as large as possible, centred, not stretched. Edges are
/// even, because 4:2:0 colour covers two pixels.
fn fit(picture: (u32, u32), video: (u32, u32)) -> RECT {
    let (pw, ph) = (u64::from(picture.0.max(1)), u64::from(picture.1.max(1)));
    let (vw, vh) = (u64::from(video.0), u64::from(video.1));
    let (mut w, mut h) = (vw, (vw * ph + pw / 2) / pw);
    if h > vh {
        (w, h) = ((vh * pw + ph / 2) / ph, vh);
    }
    // A difference of a pixel or two is rounding, not a bar.
    let snap = |n: u64, full: u64| if full - n <= 2 { full } else { (n & !1).max(2) };
    let (w, h) = (snap(w, vw), snap(h, vh));
    let (x, y) = (((vw - w) / 2) & !1, ((vh - h) / 2) & !1);
    RECT {
        left: x as i32,
        top: y as i32,
        right: (x + w) as i32,
        bottom: (y + h) as i32,
    }
}

struct Stage {
    input: (u32, u32),
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
}

impl Converter {
    pub fn new(gpu: &Gpu, width: u32, height: u32, fps: u32) -> Result<Self> {
        Ok(Self {
            video_device: gpu.device.cast()?,
            video_context: gpu.context.cast()?,
            context: gpu.context.clone(),
            output: (width, height),
            fps,
            stage: None,
        })
    }

    fn build(&self, input: (u32, u32)) -> Result<Stage> {
        let rate = DXGI_RATIONAL {
            Numerator: self.fps,
            Denominator: 1,
        };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: input.0,
            InputHeight: input.1,
            OutputFrameRate: rate,
            OutputWidth: self.output.0,
            OutputHeight: self.output.1,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        // The encoder's surfaces are padded to 16 pixels, so write only the visible part.
        let target = RECT {
            left: 0,
            top: 0,
            right: self.output.0 as i32,
            bottom: self.output.1 as i32,
        };
        // SAFETY: descriptors and rects outlive the calls; objects come from one device.
        unsafe {
            let enumerator = self.video_device.CreateVideoProcessorEnumerator(&desc)?;
            let processor = self.video_device.CreateVideoProcessor(&enumerator, 0)?;
            let vc = &self.video_context;
            vc.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            // Driver "enhancements" would alter the recording.
            vc.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            vc.VideoProcessorSetStreamColorSpace1(
                &processor,
                0,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
            vc.VideoProcessorSetOutputColorSpace1(
                &processor,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            );
            vc.VideoProcessorSetOutputTargetRect(&processor, true, Some(&target));
            // Bars appear when the picture's shape differs from the video's.
            let black = D3D11_VIDEO_COLOR {
                Anonymous: D3D11_VIDEO_COLOR_0 {
                    RGBA: D3D11_VIDEO_COLOR_RGBA {
                        R: 0.0,
                        G: 0.0,
                        B: 0.0,
                        A: 1.0,
                    },
                },
            };
            vc.VideoProcessorSetOutputBackgroundColor(&processor, false, &black);
            Ok(Stage {
                input,
                enumerator,
                processor,
            })
        }
    }

    /// Writes the part `crop` of `source` into the NV12 texture `target`, scaled to fit.
    pub fn convert(
        &mut self,
        source: &ID3D11Texture2D,
        crop: Option<RECT>,
        target: &ID3D11Texture2D,
    ) -> Result<()> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: desc is a valid out-pointer.
        unsafe { source.GetDesc(&mut desc) };
        let input = (desc.Width, desc.Height);
        let stage = match self.stage.take() {
            Some(stage) if stage.input == input => stage,
            _ => self.build(input)?,
        };
        let crop = crop.unwrap_or(RECT {
            left: 0,
            top: 0,
            right: input.0 as i32,
            bottom: input.1 as i32,
        });
        let place = fit(
            (
                (crop.right - crop.left) as u32,
                (crop.bottom - crop.top) as u32,
            ),
            self.output,
        );
        // SAFETY: both rectangles outlive the calls, and the processor belongs to this context.
        unsafe {
            let vc = &self.video_context;
            vc.VideoProcessorSetStreamSourceRect(&stage.processor, 0, true, Some(&crop));
            vc.VideoProcessorSetStreamDestRect(&stage.processor, 0, true, Some(&place));
        }
        let result = self.blit(&stage, source, target);
        self.stage = Some(stage);
        result
    }

    fn blit(
        &self,
        stage: &Stage,
        source: &ID3D11Texture2D,
        target: &ID3D11Texture2D,
    ) -> Result<()> {
        let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let (mut in_view, mut out_view) = (None, None);
        // SAFETY: both textures belong to this device, the views outlive the blit, and the
        // ManuallyDrop'd input view is released right after it.
        unsafe {
            self.video_device.CreateVideoProcessorInputView(
                source,
                &stage.enumerator,
                &in_desc,
                Some(&mut in_view),
            )?;
            self.video_device.CreateVideoProcessorOutputView(
                target,
                &stage.enumerator,
                &out_desc,
                Some(&mut out_view),
            )?;
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(in_view),
                ..Default::default()
            };
            let result = self.video_context.VideoProcessorBlt(
                &stage.processor,
                out_view.as_ref(),
                0,
                std::slice::from_ref(&stream),
            );
            ManuallyDrop::drop(&mut stream.pInputSurface);
            // Submit now; the WGC buffer is handed back as soon as the caller drops the frame.
            self.context.Flush();
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_centred_and_never_stretched() {
        let place = |p, v| {
            let r = fit(p, v);
            (r.left, r.top, r.right, r.bottom)
        };
        assert_eq!(place((2560, 1440), (1920, 1080)), (0, 0, 1920, 1080));
        assert_eq!(place((1000, 1000), (1920, 1080)), (420, 0, 1500, 1080));
        assert_eq!(place((3440, 1440), (1920, 1080)), (0, 138, 1920, 942));
        assert_eq!(place((1921, 1081), (1920, 1080)), (0, 0, 1920, 1080));
        assert_eq!(place((1, 5000), (1920, 1080)), (958, 0, 960, 1080));
    }
}
