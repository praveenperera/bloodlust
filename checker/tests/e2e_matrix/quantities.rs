//! Compare static maxima against the meter for both profiles

use std::collections::BTreeMap;

use crate::harness::{
    Profile, Selection, Target, TempDir, check_fixture, clean_command, fixtures, pinned_cargo,
};

#[test]
fn proven_limits_cover_the_observed_calls() {
    let selection = Selection {
        package: "counts",
        target: Target::Bin,
        features: "",
        expect: "counts/expect.json",
    };
    let build = TempDir::new("measured");
    for profile in [Profile::Dev, Profile::Release] {
        let checked = check_fixture(selection, profile);
        assert_eq!(checked.status, Some(0), "{}", checked.stderr);
        let roots = checked.result["report"]["roots"].as_array().unwrap();
        let cargo = pinned_cargo();
        let output = clean_command(&cargo)
            .env("RUSTC", cargo.with_file_name("rustc"))
            .args(["run", "--locked", "-p", "counts", "--manifest-path"])
            .arg(fixtures().join("Cargo.toml"))
            .arg("--target-dir")
            .arg(build.path("build"))
            .args(profile.args())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8(output.stdout).unwrap();
        let mut samples = BTreeMap::new();
        for line in text.lines() {
            let (name, requests) = line.split_once(' ').unwrap();
            samples
                .entry(name)
                .or_insert_with(Vec::new)
                .push(requests.parse::<u64>().unwrap());
        }
        assert_eq!(roots.len(), samples.len());
        for root in roots {
            let name = root["path"]
                .as_str()
                .unwrap()
                .strip_prefix("crate::")
                .unwrap();
            let measured = *samples[name].iter().max().unwrap();
            let bounds = &root["bounds"];
            for key in ["returns", "prefixes"] {
                let count = &bounds[key]["allocations"];
                if let Some(maximum) = count["maximum"].as_u64() {
                    assert!(
                        maximum >= measured,
                        "{profile:?} {name} {key}: {maximum} < {measured}"
                    );
                } else {
                    assert!(
                        matches!(name, "limited" | "recursion")
                            || (name == "caller" && key == "prefixes"),
                        "{profile:?} {name}: {count}"
                    );
                    assert_eq!(count["kind"], "repeated");
                }
            }
            if name == "caller" {
                assert_eq!(measured, 3);
                assert_eq!(bounds["returns"]["allocations"]["maximum"], 3);
            }
        }
    }
}
