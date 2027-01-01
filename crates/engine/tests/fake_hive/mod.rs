//! The hive's CLI as a script that records its calls. A test crate uses it with
//! `mod fake_gateway; mod fake_hive;`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use paseka_engine::hive_series::HiveCli;

use crate::fake_gateway::Scratch;

/// A hive CLI at `scratch/hive` that records each call's arguments on one line and
/// `HIVE_CONFIG` on the next in `scratch/calls`, and answers `create` as the hive does: the card
/// `card-<n>` of the `n`-th distinct idempotency key, the same card for a key it saw.
pub(crate) fn scripted_hive(scratch: &Scratch) -> (HiveCli, PathBuf) {
    let calls = scratch.path("calls");
    let keys = scratch.path("keys");
    let script = scratch.path("hive");
    let body = format!(
        "#!/bin/sh\nprintf '%s|' \"$@\" >> '{calls}'\necho >> '{calls}'\n\
         echo \"$HIVE_CONFIG\" >> '{calls}'\n[ \"$1\" = create ] || exit 0\n\
         for arg in \"$@\"; do case \"$arg\" in --idem=*) idem=\"${{arg#--idem=}}\" ;; esac; done\n\
         touch '{keys}'\nn=$(grep -nxF \"$idem\" '{keys}' | cut -d: -f1)\n\
         if [ -z \"$n\" ]; then echo \"$idem\" >> '{keys}'; n=$(grep -c '' '{keys}'); fi\n\
         echo \"{{\\\"id\\\": \\\"card-$n\\\"}}\"\n",
        calls = calls.display(),
        keys = keys.display()
    );
    fs::write(&script, body).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let cli = HiveCli {
        argv: vec![script.to_str().unwrap().to_owned()],
        config: scratch.path("hive.toml"),
    };
    (cli, calls)
}

/// The arguments of each call the scripted hive CLI recorded in `calls`, and the `HIVE_CONFIG`
/// of each.
pub(crate) fn recorded(calls: &Path) -> (Vec<Vec<String>>, Vec<String>) {
    let text = fs::read_to_string(calls).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let args = lines
        .iter()
        .step_by(2)
        .map(|l| {
            l.trim_end_matches('|')
                .split('|')
                .map(str::to_owned)
                .collect()
        })
        .collect();
    let configs = lines
        .iter()
        .skip(1)
        .step_by(2)
        .map(|l| (*l).to_owned())
        .collect();
    (args, configs)
}
