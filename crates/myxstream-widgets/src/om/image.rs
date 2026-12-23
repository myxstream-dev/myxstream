//! App-owned raster images. The primitive accepts only an already-created
//! iced handle (or decoded RGBA); decoding untrusted bytes remains in
//! `myxstream-artwork`.

use std::borrow::Cow;

use iced::widget::{column, image, image::FilterMethod, image::Handle};
use iced::{ContentFit, Element, Length};

use crate::deck::FaceImage;
use crate::semantics::{Role, SemanticWidget, Semantics};

const IMAGE_BAND_SPACING: u32 = 0;

/// A non-interactive, app-owned raster that reports its logical source.
#[derive(Debug)]
pub struct OmImage<'a> {
    handle: Handle,
    source: Cow<'a, str>,
    object_name: Option<String>,
    width: Length,
    height: Length,
    opacity: f32,
}

impl<'a> OmImage<'a> {
    /// Builds from a pre-created app-owned handle. Callers must not use this
    /// to bypass the artwork decoder for untrusted input.
    #[must_use]
    pub fn new(handle: Handle, source: impl Into<Cow<'a, str>>) -> Self {
        Self {
            handle,
            source: source.into(),
            object_name: None,
            width: Length::Shrink,
            height: Length::Shrink,
            opacity: 1.0,
        }
    }

    /// Builds a handle from already-decoded RGBA8 pixels. No decoding is
    /// performed by this API.
    #[must_use]
    pub fn from_rgba(
        width: u32,
        height: u32,
        rgba: impl Into<Vec<u8>>,
        source: impl Into<Cow<'a, str>>,
    ) -> Self {
        Self::new(Handle::from_rgba(width, height, rgba.into()), source)
    }

    /// The app-owned renderer handle. Cloning it preserves its cache id.
    #[must_use]
    pub const fn handle(&self) -> &Handle {
        &self.handle
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }

    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    #[must_use]
    pub fn height(mut self, height: impl Into<Length>) -> Self {
        self.height = height.into();
        self
    }

    #[must_use]
    pub fn opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity.clamp(0.0, 1.0);
        self
    }
}

impl<'a, Message: 'a> From<OmImage<'a>> for Element<'a, Message> {
    fn from(raster: OmImage<'a>) -> Self {
        let mut semantics = Semantics::new("Image", Role::Image);
        semantics.object_name = raster.object_name;
        semantics.state.source = Some(raster.source.into_owned());
        SemanticWidget::new(
            semantics,
            image(raster.handle)
                .width(raster.width)
                .height(raster.height)
                .opacity(raster.opacity)
                .content_fit(ContentFit::Contain),
        )
        .into()
    }
}

/// A decoded face rendered as contiguous horizontal upload bands while
/// retaining one semantic image node.
#[derive(Debug)]
pub struct OmTiledImage<'a> {
    bands: Vec<(Handle, u16)>,
    source: Cow<'a, str>,
    object_name: Option<String>,
    width: Length,
    height: Length,
    pixel_exact: bool,
}

impl<'a> OmTiledImage<'a> {
    #[must_use]
    pub fn new(face: &FaceImage, source: impl Into<Cow<'a, str>>) -> Self {
        Self {
            bands: face
                .bands()
                .iter()
                .map(|band| {
                    (
                        // clone: the semantic image owns each reference-counted upload band.
                        band.handle.clone(),
                        u16::try_from(band.height).unwrap_or(u16::MAX),
                    )
                })
                .collect(),
            source: source.into(),
            object_name: None,
            width: Length::Shrink,
            height: Length::Shrink,
            pixel_exact: false,
        }
    }

    /// Draws each image pixel unsmoothed (nearest filtering): for a box the
    /// caller sizes to one image pixel per display pixel.
    #[must_use]
    pub fn pixel_exact(mut self, exact: bool) -> Self {
        self.pixel_exact = exact;
        self
    }

    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }

    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    #[must_use]
    pub fn height(mut self, height: impl Into<Length>) -> Self {
        self.height = height.into();
        self
    }
}

impl<'a, Message: 'a> From<OmTiledImage<'a>> for Element<'a, Message> {
    fn from(raster: OmTiledImage<'a>) -> Self {
        let mut semantics = Semantics::new("Image", Role::Image);
        semantics.object_name = raster.object_name;
        semantics.state.source = Some(raster.source.into_owned());
        let filter = if raster.pixel_exact {
            FilterMethod::Nearest
        } else {
            FilterMethod::Linear
        };
        let bands = raster.bands.into_iter().map(|(handle, rows)| {
            image(handle)
                .width(Length::Fill)
                .height(Length::FillPortion(rows))
                .content_fit(ContentFit::Fill)
                .filter_method(filter)
                .into()
        });
        SemanticWidget::new(
            semantics,
            column(bands)
                .spacing(IMAGE_BAND_SPACING)
                .width(raster.width)
                .height(raster.height),
        )
        .into()
    }
}

#[cfg(test)]
mod tests;
