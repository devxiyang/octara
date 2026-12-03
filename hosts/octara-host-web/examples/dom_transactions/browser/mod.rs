//! Shared setup for Wasm DOM regression fixtures.

use octara::runtime::engine::HostEngine;
use octara::tree::tables::AuthoredStyle;
use octara::tree::{NodeChange, Tree, TreeDelta};
use octara_core::model::geometry::{Rect, Size, WindowViewport};
use octara_core::model::paint::{Canvas, CanvasOp, Path};
use octara_core::model::style::StyleProp;
use octara_core::model::theme::rgb;
use octara_host_web::DomEngine;
use std::sync::Arc;
use std::time::Duration;
use wasm_bindgen::JsCast;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, HtmlElement};

mod clipboard;
mod interaction;
mod layout;
mod motion;
mod scroll;
mod text;
mod transactions;

const VIEWPORT: WindowViewport = WindowViewport { size: Size::new(400.0, 300.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0 };

fn style(props: impl IntoIterator<Item = StyleProp>) -> NodeChange {
    NodeChange::Style(Box::new(AuthoredStyle { base: props.into_iter().collect(), ..Default::default() }))
}

fn drawing(color: u32) -> Arc<[CanvasOp]> {
    let mut canvas = Canvas::new(40.0, 30.0);
    canvas.clip(Rect::new(0.0, 0.0, 40.0, 30.0), 2.0, |canvas| {
        canvas.fill(&Path::rect(Rect::new(0.0, 0.0, 40.0, 30.0)), rgb(color));
    });
    canvas.into_ops().into()
}

fn settle(engine: &mut DomEngine, tree: &mut Tree, mut delta: TreeDelta) {
    for _ in 0..32 {
        let feedback = engine.project(tree, &delta, VIEWPORT, 0.0).unwrap();
        if feedback.updates.is_empty() {
            engine.commit(tree, VIEWPORT, Duration::ZERO);
            return;
        }
        delta = TreeDelta::default();
        for update in feedback.updates {
            delta.merge(tree.apply_runtime(update));
        }
    }
    panic!("DOM feedback did not converge");
}

fn element(surface: &HtmlElement, name: &str) -> HtmlElement {
    surface.query_selector(&format!("[data-octara-id={name}]")).unwrap().unwrap().dyn_into().unwrap()
}

fn pixel_at(element: &HtmlElement, x: i16) -> Vec<u8> {
    element
        .unchecked_ref::<HtmlCanvasElement>()
        .get_context("2d")
        .unwrap()
        .unwrap()
        .dyn_into::<CanvasRenderingContext2d>()
        .unwrap()
        .get_image_data(x.into(), 0_i16.into(), 1_i16.into(), 1_i16.into())
        .unwrap()
        .data()
        .0
}
