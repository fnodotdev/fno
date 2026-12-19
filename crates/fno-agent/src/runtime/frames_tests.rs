use super::*;
use std::collections::BTreeMap as Map;

/// One png per (sha, view-theme): dark views at `head` flip one pixel so
/// the differ path has a real case.
struct FakeProbe(Map<String, Map<String, String>>);

impl FramesProbe for FakeProbe {
    fn render_sha(
        &self,
        _repo: &Path,
        sha: &str,
        views: &[FrameView],
        out_dir: &Path,
    ) -> Result<(), String> {
        let served = self
            .0
            .get(sha)
            .ok_or_else(|| format!("no frames for {sha}"))?;
        std::fs::create_dir_all(out_dir).unwrap();
        for v in views {
            let key = v.key();
            let digest = served
                .get(&key)
                .ok_or_else(|| format!("no frame for {key} at {sha}"))?;
            let path = out_dir.join(format!("{key}.png"));
            write_png(&path, digest);
        }
        Ok(())
    }
}

/// A tiny valid png whose decoded pixels encode the digest text, so two
/// digests never collide and one flipped pixel reads as a differ.
fn write_png(path: &Path, digest: &str) {
    let file = std::fs::File::create(path).unwrap();
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), 4, 1);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().unwrap();
    let bytes = digest.as_bytes();
    let px: Vec<u8> = bytes
        .chunks_exact(4)
        .flat_map(|c| c.iter().copied())
        .collect();
    w.write_image_data(&px).unwrap();
}

fn served(values: &[&str]) -> Map<String, String> {
    let keys = ["dark", "light"];
    keys.iter()
        .zip(values.iter())
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

#[test]
fn identical_frames_carry_and_a_flipped_view_names_itself() {
    let dir = std::env::temp_dir().join(format!("fno-frames-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let node = "test-frames";
    let mut fake = Map::new();
    fake.insert(
        "aaaaaaaaaa1".to_string(),
        served(&["p1p1p1p1p1p1p1p1", "q1q1q1q1q1q1q1q1"]),
    );
    fake.insert(
        "aaaaaaaaaa2".to_string(),
        served(&["p1p1p1p1p1p1p1p1", "q1q1q1q1q1q1q1q1"]),
    );
    fake.insert(
        "aaaaaaaaaa3".to_string(),
        served(&["p1p1p1p1p1p1p1p2", "q1q1q1q1q1q1q1q1"]),
    );
    let probe = FakeProbe(fake);
    let repo = std::path::Path::new("/nonexistent");
    assert_eq!(
        compare_frames(&probe, &dir, repo, node, "aaaaaaaaaa1", "aaaaaaaaaa2"),
        FramesVerdict::Identical
    );
    assert_eq!(
        compare_frames(&probe, &dir, repo, node, "aaaaaaaaaa1", "aaaaaaaaaa3"),
        FramesVerdict::Differ(vec!["dark".to_string()])
    );
    assert!(matches!(
        compare_frames(&probe, &dir, repo, node, "aaaaaaaaaa9", "aaaaaaaaaa1"),
        FramesVerdict::Unprovable(_)
    ));
    let _ = std::fs::remove_dir_all(&dir);
}
