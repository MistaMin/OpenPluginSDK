//! A whole plugin page from a list of parameters: name them under a few titles and the SDK places
//! and draws the controls, the meters and the graphs. No coordinates.

mod editor;
mod graph;
mod meter;
mod page;
mod parts;
#[cfg(test)]
mod tests;

use openplugin_core::{Editor, EditorHost, PluginInfo};

pub use goodlookindri::theme::Theme;

/// A plugin page described by its content. No coordinates.
pub struct Panel {
    info: &'static PluginInfo,
    theme: Theme,
    /// Title and parameter ids, in the order they were added.
    sections: Vec<(String, Vec<String>)>,
    hidden: Vec<String>,
    left: Vec<Meter>,
    right: Vec<Meter>,
    graphs: Vec<Graph>,
}

impl Panel {
    /// A complete page already: one section per [`ParamInfo::group`](openplugin_core::ParamInfo::group),
    /// dark theme, no meters.
    pub fn new(info: &'static PluginInfo) -> Self {
        Self {
            info,
            theme: Theme::dark(),
            sections: Vec::new(),
            hidden: Vec::new(),
            left: Vec::new(),
            right: Vec::new(),
            graphs: Vec::new(),
        }
    }

    /// Another look: one of the [`Theme`] constructors, in your colour if you like.
    pub fn theme(mut self, theme: Theme) -> Self {
        self.theme = theme;
        self
    }

    /// A titled card with these parameters, in this order. The first section you add holds the
    /// main controls.
    pub fn section(mut self, title: &str, ids: &[&str]) -> Self {
        self.sections.push((
            title.to_string(),
            ids.iter().map(|id| id.to_string()).collect(),
        ));
        self
    }

    /// Leaves a parameter out on purpose.
    pub fn hide(mut self, id: &str) -> Self {
        self.hidden.push(id.to_string());
        self
    }

    /// Meters left of the page. A second call adds to the first.
    pub fn left(mut self, meters: impl IntoIterator<Item = Meter>) -> Self {
        self.left.extend(meters);
        self
    }

    /// Meters right of the page. A second call adds to the first.
    pub fn right(mut self, meters: impl IntoIterator<Item = Meter>) -> Self {
        self.right.extend(meters);
        self
    }

    /// A graph beside or above the sections. Two share the width.
    pub fn graph(mut self, graph: Graph) -> Self {
        self.graphs.push(graph);
        self
    }

    /// The editor, for `editor = make_editor`. Always `Some`.
    pub fn open(self, host: EditorHost) -> Option<Box<dyn Editor>> {
        Some(Box::new(editor::PanelEditor::new(self, host)))
    }
}

/// A level meter beside the page. The plugin sends the levels from
/// [`Plugin::meters`](openplugin_core::Plugin::meters); [`Levels`](openplugin_core::Levels) fills them in.
pub struct Meter {
    kind: MeterKind,
    trim: Option<String>,
}

enum MeterKind {
    Input,
    Output,
    Reduction,
}

impl Meter {
    const fn of(kind: MeterKind) -> Self {
        Self { kind, trim: None }
    }

    /// The level going in ([`MeterFrame::input_db`](openplugin_core::MeterFrame::input_db)), titled "IN".
    pub fn input() -> Self {
        Self::of(MeterKind::Input)
    }

    /// The level going out ([`MeterFrame::output_db`](openplugin_core::MeterFrame::output_db)), titled "OUT".
    pub fn output() -> Self {
        Self::of(MeterKind::Output)
    }

    /// Gain reduction ([`MeterFrame::reduction_db`](openplugin_core::MeterFrame::reduction_db)), titled "GR".
    pub fn reduction() -> Self {
        Self::of(MeterKind::Reduction)
    }

    /// A small knob for this parameter under the meter.
    pub fn trim(mut self, id: &str) -> Self {
        self.trim = Some(id.to_string());
        self
    }
}

/// A curve made from the parameter values. It is drawn again when a value changes.
pub struct Graph {
    kind: GraphKind,
    curve: Curve,
}

type Curve = Box<dyn Fn(&Values, f32) -> f32>;

enum GraphKind {
    Transfer,
    Response,
}

impl Graph {
    /// Output dB against input dB, -60 to 0, with a live dot at the input level.
    pub fn transfer(f: impl Fn(&Values, f32) -> f32 + 'static) -> Self {
        Self {
            kind: GraphKind::Transfer,
            curve: Box::new(f),
        }
    }

    /// Gain in dB against frequency in Hz, 20 Hz to 20 kHz, -18 to +18 dB.
    pub fn response(f: impl Fn(&Values, f32) -> f32 + 'static) -> Self {
        Self {
            kind: GraphKind::Response,
            curve: Box::new(f),
        }
    }
}

/// The current parameter values in plain units.
pub struct Values {
    info: &'static PluginInfo,
    /// One plain value per parameter, in the order of the table.
    now: Vec<f32>,
}

impl Values {
    /// The value of the parameter with this id. An unknown id gives 0, and the checker reports it.
    pub fn get(&self, id: &str) -> f32 {
        match self.info.params.iter().position(|p| p.id == id) {
            Some(i) => self.now[i],
            None => {
                crate::record::note(page::unknown("The graph asks for", id, self.info.params));
                0.0
            }
        }
    }
}
