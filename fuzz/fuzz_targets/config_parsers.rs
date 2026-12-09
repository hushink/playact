#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let _ = playact::config::TreeSpec::from_json_str(text);
    let _ = playact::config::TreeSpec::from_toml_str(text);
    let _ = playact::config::TreeSpec::from_yaml_str(text);
    let _ = playact::config::TreeSpec::from_ron_str(text);
});
