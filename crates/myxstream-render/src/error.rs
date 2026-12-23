use myxstream_artwork::RasterError;

/// A synchronous rendering or payload-encoding failure.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RenderError {
    /// A raster violates the shared surface guard.
    #[error("render surface dimensions are invalid")]
    Raster(#[from] RasterError),
    /// The bundled or discovered font bytes are not a supported font.
    #[error("font data is invalid")]
    Font,
    /// A glyph SVG cannot be parsed or rasterised.
    #[error("glyph artwork is invalid")]
    Glyph,
    /// A clock-bearing native face was composed without an injected time.
    #[error("clock faces require a supplied wall-clock value")]
    FaceTimeRequired,
    /// A complete deck-art palette role required by presentation is absent.
    #[error("deck artwork palette is incomplete")]
    ArtworkPaletteRequired,
    /// The native transform is not one the device library defines.
    #[error("native image rotation is unsupported")]
    Rotation,
    /// Integer arithmetic exceeded a representable payload size.
    #[error("encoded image is too large")]
    ImageTooLarge,
    /// libjpeg-turbo rejected the image or settings.
    #[error("JPEG encoding failed")]
    Jpeg(#[source] turbojpeg::Error),
    /// PNG encoding for a preview or review sheet failed.
    #[error("PNG encoding failed")]
    Png(#[source] image::ImageError),
    /// A renderer cache lock was poisoned by a failed caller thread.
    #[error("render cache is unavailable")]
    Cache,
}

impl From<turbojpeg::Error> for RenderError {
    fn from(error: turbojpeg::Error) -> Self {
        Self::Jpeg(error)
    }
}

impl From<image::ImageError> for RenderError {
    fn from(error: image::ImageError) -> Self {
        Self::Png(error)
    }
}
