//! A CLAP plugin with `preset_count() == 0` in its own process: no preset-discovery factory,
//! no `clap.preset-load` extension, and the unchanged plugin factory and parameter list.

use openplugin_core::{Category, ParamInfo, Plugin, PluginInfo, Unit};
use openplugin_targets::clap::{entry_get_factory, set_creator};
use openplugin_targets::clap_abi::*;
use openplugin_targets::ClapAdapter;

static PARAMS: [ParamInfo; 2] = [ParamInfo::new("g", "Gain", -12.0, 12.0, 0.0, Unit::Db), ParamInfo::new("m", "Mix", 0.0, 1.0, 0.5, Unit::None)];
static INFO: PluginInfo = PluginInfo::new("test.clap.nopresets", "No Presets", "Tests", "1", Category::Utility, &PARAMS);

#[derive(Default)]
struct NoP {
    g: f32,
    m: f32,
}

impl Plugin for NoP {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        match id {
            "g" => self.g = value,
            "m" => self.m = value,
            _ => return false,
        }
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        match id {
            "g" => Some(self.g),
            "m" => Some(self.m),
            _ => None,
        }
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
    fn save_state(&mut self) -> Option<Vec<u8>> {
        Some(Vec::new())
    }
    fn load_state(&mut self, _: &[u8]) -> bool {
        true
    }
}

#[test]
fn no_presets_means_no_factory_no_extension_and_same_parameters() {
    set_creator(|| Box::new(NoP::default()));
    unsafe {
        assert!(entry_get_factory(FACTORY_PRESET_DISCOVERY.as_ptr() as *const _).is_null());
        assert!(entry_get_factory(FACTORY_PRESET_DISCOVERY_COMPAT.as_ptr() as *const _).is_null());

        // Plugin factory unchanged: one descriptor, creatable plugin with same params.
        let factory = entry_get_factory(c"clap.plugin-factory".as_ptr()) as *const clap_plugin_factory;
        assert!(!factory.is_null());
        assert_eq!((*factory).get_plugin_count.unwrap()(factory), 1);
        let desc = (*factory).get_plugin_descriptor.unwrap()(factory, 0);
        assert!(!desc.is_null());
        let plugin = (*factory).create_plugin.unwrap()(factory, std::ptr::null(), (*desc).id);
        assert!(!plugin.is_null());
        assert!((*plugin).init.unwrap()(plugin));
        assert!((*plugin).get_extension.unwrap()(plugin, EXT_PRESET_LOAD.as_ptr() as *const _).is_null());
        assert!((*plugin).get_extension.unwrap()(plugin, EXT_PRESET_LOAD_COMPAT.as_ptr() as *const _).is_null());
        let params = (*plugin).get_extension.unwrap()(plugin, EXT_PARAMS.as_ptr() as *const _) as *const clap_plugin_params;
        assert!(!params.is_null());
        assert_eq!((*params).count.unwrap()(plugin) as usize, PARAMS.len());
        (*plugin).destroy.unwrap()(plugin);

        // Same through the direct adapter.
        let mut adapter = ClapAdapter::new(NoP::default());
        let p = adapter.as_plugin();
        assert!((*p).get_extension.unwrap()(p, EXT_PRESET_LOAD.as_ptr() as *const _).is_null());
        assert_eq!((*adapter_params(p)).count.unwrap()(p) as usize, PARAMS.len());
        let _ = &mut adapter;
    }
}

unsafe fn adapter_params(p: *const clap_plugin) -> *const clap_plugin_params {
    unsafe { (*p).get_extension.unwrap()(p, EXT_PARAMS.as_ptr() as *const _) as *const clap_plugin_params }
}
