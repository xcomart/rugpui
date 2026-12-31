//! What a deeply nested form costs to lay out.

use gpui::{
    AnyElement, App, Bounds, Context, Element, ElementId, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, Render, Style, TestAppContext, VisualTestContext, Window, div,
    prelude::*, px, size,
};
use std::{cell::Cell, panic::Location, rc::Rc};

/// A leaf with a size of its own, counting how often it is asked for it.
struct Leaf(Rc<Cell<usize>>);

impl IntoElement for Leaf {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Leaf {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, ()) {
        let measured = self.0.clone();
        let layout = window.request_measured_layout(Style::default(), move |_, _, _, _| {
            measured.set(measured.get() + 1);
            size(px(80.), px(20.))
        });
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }
}

struct Nested {
    depth: usize,
    measured: Rc<Cell<usize>>,
}

impl Render for Nested {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mut child: AnyElement = Leaf(self.measured.clone()).into_any_element();
        for _ in 0..self.depth {
            child = div().flex().flex_col().child(child).into_any_element();
        }
        child
    }
}

/// How often one frame measures a leaf under `depth` nested columns.
fn measurements(depth: usize, cx: &mut TestAppContext) -> usize {
    let measured = Rc::new(Cell::new(0));
    let window = cx.add_window({
        let measured = measured.clone();
        move |_, _| Nested { depth, measured }
    });
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();
    measured.set(0);
    window.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
    cx.run_until_parked();
    measured.get()
}

/// Every level of nesting used to double the work below it, which made a
/// settings form cost more to lay out than everything else in its frame. This
/// is what `vendor/taffy` is carried for: it fails when gpui goes back to a
/// taffy whose measure cache evicts what the next question asks for.
#[gpui::test]
fn nested_columns_do_not_multiply_the_measuring(cx: &mut TestAppContext) {
    let shallow = measurements(4, cx);
    let deep = measurements(14, cx);
    assert!(shallow > 0);
    assert!(
        deep <= shallow + 4,
        "a leaf was measured {shallow} times under 4 columns and {deep} times under 14"
    );
}
