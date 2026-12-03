//! Image, video, icon, and canvas builders.

use super::super::{prop::IntoProp, style::Styled};
use super::{Content, El, element};
use octara_core::model::{
    image::{ImageSource, ImageState, VideoSource},
    paint::{Canvas, Icon, Image, NodeIcon, ObjectFit},
    style::Position,
};
use octara_core::runtime::{ReadCx, Signal};
use octara_core::tree::NodeContent;
use std::sync::Arc;

#[track_caller]
pub fn image(image: &Image) -> El {
    element(Content::Node(NodeContent::Image { image: image.clone(), fit: ObjectFit::default() }))
}

/// An image loaded when visible or in the viewport's prefetch band.
#[track_caller]
pub fn image_source(source: impl IntoProp<ImageSource>) -> El {
    element(Content::Media { source: source.into_prop(), fit: ObjectFit::default() })
}

/// A video played by the application's video module.
/// Without a video adapter, displays the poster when one is supplied.
#[track_caller]
pub fn video(source: VideoSource) -> El {
    element(Content::Video(source)).position(Position::Relative)
}

#[track_caller]
pub fn icon(icon: Icon) -> El {
    element(Content::Node(NodeContent::Icon(Arc::new(NodeIcon::new(&icon, None)))))
}

#[track_caller]
pub fn canvas(draw: impl FnMut(&mut ReadCx<'_>, &mut Canvas) + 'static) -> El {
    element(Content::Canvas(Box::new(draw)))
}

impl El {
    pub fn object_fit(mut self, object_fit: ObjectFit) -> Self {
        match &mut self.props.content {
            Content::Node(NodeContent::Image { fit, .. }) | Content::Media { fit, .. } => *fit = object_fit,
            _ => panic!("object_fit requires an image element"),
        }
        self
    }

    /// Publishes image load and header-probe state to a reactive signal.
    pub fn observe_image_state(mut self, signal: Signal<ImageState>) -> Self {
        self.props.rare_mut().image_state = Some(signal);
        self
    }
}
