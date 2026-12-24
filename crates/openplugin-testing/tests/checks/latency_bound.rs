use openplugin::prelude::*;
use openplugin_testing::check_latency_bound;

static PARAMS: [ParamInfo; 3] = [
    ParamInfo::new("gain", "Gain", 0.0, 2.0, 1.0, Unit::None),
    ParamInfo::new("lookahead", "Lookahead", 0.0, 1.0, 0.0, Unit::Toggle),
    ParamInfo::new("quality", "Quality", 0.0, 2.0, 0.0, Unit::Choice).with_choices(&["Low", "Linear", "High"]),
];
static INFO: PluginInfo = PluginInfo::new("test.bound", "Bound", "test", "0", Category::Dynamics, &PARAMS);

/// Lookahead costs 64 samples and the middle quality 32. The latency follows three blocks later.
struct Lookahead {
    promise: Option<usize>,
    values: [f32; 3],
    latency: usize,
    wait: usize,
}

fn lookahead(promise: Option<usize>) -> impl Fn() -> Lookahead {
    move || Lookahead { promise, values: [1.0, 0.0, 0.0], latency: 0, wait: 0 }
}

impl Plugin for Lookahead {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let Some(i) = PARAMS.iter().position(|p| p.id == id) else { return false };
        self.values[i] = PARAMS[i].clamp(value);
        self.wait = 3;
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        PARAMS.iter().position(|p| p.id == id).map(|i| self.values[i])
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {
        self.wait = self.wait.saturating_sub(1);
        if self.wait == 0 {
            self.latency = 64 * self.values[1] as usize + if self.values[2] == 1.0 { 32 } else { 0 };
        }
    }
    fn latency(&self) -> usize {
        self.latency
    }
    fn max_latency(&self) -> Option<usize> {
        self.promise
    }
}

#[test]
fn the_right_promise_passes() {
    check_latency_bound(lookahead(Some(96))).unwrap();
}

#[test]
fn no_promise_fails_and_names_the_parameter() {
    let message = check_latency_bound(lookahead(None)).unwrap_err();
    assert!(message.contains("64 samples with parameter \"lookahead\" at 1, over the 0 of latency()"), "{message}");
}

#[test]
fn a_step_between_the_ends_is_tried() {
    let message = check_latency_bound(|| Lookahead { values: [1.0, 0.0, 0.0], ..lookahead(Some(16))() }).unwrap_err();
    assert!(message.contains("\"lookahead\""), "{message}");
    // Only the middle quality is over a promise that covers neither together.
    let together = check_latency_bound(lookahead(Some(64))).unwrap_err();
    assert!(together.contains("96 samples with gain = ") && together.contains("quality = 1"), "{together}");
}
