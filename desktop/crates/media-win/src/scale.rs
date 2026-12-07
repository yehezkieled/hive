//! Crop, scale and colour conversion on the card: the view of a BGRA desktop texture
//! into an NV12 texture of the encoded size, BT.709 limited range.

use hive_desktop_wire::msg::Rect;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    ID3D11VideoContext1, ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
    ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
    DXGI_RATIONAL,
};
use windows::core::{Interface, Result};

/// The card's video processor, kept while the sizes stay the same.
#[derive(Debug)]
pub(crate) struct Scaler {
    device: ID3D11VideoDevice,
    context: ID3D11VideoContext1,
    processor: Option<Processor>,
    input: Option<(ID3D11Texture2D, ID3D11VideoProcessorInputView)>,
    output: Option<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
}

#[derive(Debug)]
struct Processor {
    sizes: ((u32, u32), (u32, u32)),
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
}

impl Scaler {
    /// The video device and context of `device`.
    pub fn new(device: &ID3D11Device, context: &ID3D11DeviceContext) -> Result<Scaler> {
        Ok(Scaler {
            device: device.cast()?,
            context: context.cast()?,
            processor: None,
            input: None,
            output: None,
        })
    }

    /// Draws `view` of `source` (`source_size`) over the whole of `target`, an NV12
    /// texture of `target_size`.
    pub fn run(
        &mut self,
        source: &ID3D11Texture2D,
        source_size: (u32, u32),
        view: Rect,
        target: &ID3D11Texture2D,
        target_size: (u32, u32),
    ) -> Result<()> {
        let sizes = (source_size, target_size);
        if self.processor.as_ref().is_none_or(|p| p.sizes != sizes) {
            self.input = None;
            self.output = None;
            self.processor = Some(self.processor_for(sizes)?);
        }
        let Some(p) = &self.processor else {
            unreachable!("set above")
        };
        let (enumerator, processor) = (p.enumerator.clone(), p.processor.clone());
        let input = match &self.input {
            Some((t, v)) if t == source => v.clone(),
            _ => {
                let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPIV {
                            MipSlice: 0,
                            ArraySlice: 0,
                        },
                    },
                };
                let mut view = None;
                // SAFETY: the texture and enumerator are live; `desc` and `view` are
                // locals that outlive the call.
                unsafe {
                    self.device.CreateVideoProcessorInputView(
                        source,
                        &enumerator,
                        &desc,
                        Some(&mut view),
                    )
                }?;
                let view = view.ok_or_else(windows::core::Error::empty)?;
                self.input = Some((source.clone(), view.clone()));
                view
            }
        };
        let output = match &self.output {
            Some((t, v)) if t == target => v.clone(),
            _ => {
                let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                    },
                };
                let mut view = None;
                // SAFETY: as for the input view.
                unsafe {
                    self.device.CreateVideoProcessorOutputView(
                        target,
                        &enumerator,
                        &desc,
                        Some(&mut view),
                    )
                }?;
                let view = view.ok_or_else(windows::core::Error::empty)?;
                self.output = Some((target.clone(), view.clone()));
                view
            }
        };
        let crop = RECT {
            left: i32::from(view.left),
            top: i32::from(view.top),
            right: i32::from(view.left) + i32::from(view.width),
            bottom: i32::from(view.top) + i32::from(view.height),
        };
        let whole = RECT {
            left: 0,
            top: 0,
            right: target_size.0 as i32,
            bottom: target_size.1 as i32,
        };
        let c = &self.context;
        // SAFETY: the processor is live and was made by this video device; the rectangles
        // are locals read during each call.
        unsafe {
            c.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            c.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            c.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&crop));
            c.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&whole));
            c.VideoProcessorSetOutputTargetRect(&processor, true, Some(&whole));
            c.VideoProcessorSetStreamColorSpace1(
                &processor,
                0,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
            c.VideoProcessorSetOutputColorSpace1(
                &processor,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            );
        }
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(input)),
            ..Default::default()
        };
        let streams = [stream];
        // SAFETY: the processor and output view are live; `streams` holds one enabled
        // stream with a live input view and no past or future frames (null pointers).
        let result = unsafe { c.VideoProcessorBlt(&processor, &output, 0, &streams) };
        let [stream] = streams;
        drop(std::mem::ManuallyDrop::into_inner(stream.pInputSurface));
        result
    }

    fn processor_for(&self, (input, output): ((u32, u32), (u32, u32))) -> Result<Processor> {
        let rate = DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: input.0,
            InputHeight: input.1,
            OutputFrameRate: rate,
            OutputWidth: output.0,
            OutputHeight: output.1,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        // SAFETY: `desc` is a local read during the call.
        let enumerator = unsafe { self.device.CreateVideoProcessorEnumerator(&desc) }?;
        // SAFETY: the enumerator is live; rate conversion index 0 always exists.
        let processor = unsafe { self.device.CreateVideoProcessor(&enumerator, 0) }?;
        Ok(Processor {
            sizes: (input, output),
            enumerator,
            processor,
        })
    }
}
