//! Compares `dsp::resample::polyphase::Resampler` with resampler calls captured from the
//! trial by research/lldb-hooks/resample_hook.py: `resample_check DIR`.
use dsp::resample::polyphase::Resampler;

fn floats(path: &str) -> std::io::Result<Vec<f32>> {
    Ok(std::fs::read(path)?.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::args().nth(1).ok_or("usage: resample_check DIR")?;
    let mut names: Vec<_> = std::fs::read_dir(&dir)?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".json"))
        .collect();
    names.sort();
    for n in names {
        let base = format!("{dir}/{}", n.trim_end_matches(".json"));
        let meta = std::fs::read_to_string(format!("{base}.json"))?;
        let num = |k: &str| -> Result<usize, Box<dyn std::error::Error>> {
            let s =
                &meta[meta.find(&format!("\"{k}\": ")).ok_or("a key is missing from the call's JSON")? + k.len() + 4..];
            Ok(s[..s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len())].parse()?)
        };
        let (l, m, ch) = (num("L")?, num("M")?, num("channels")?);
        let r = Resampler::new(l as f32 / m as f32, num("quality")?);
        assert_eq!(r.ratio(), (l, m));
        let (taps, input, out) =
            (floats(&format!("{base}.taps"))?, floats(&format!("{base}.in"))?, floats(&format!("{base}.out"))?);
        let diff = |a: &[f32], b: &[f32]| a.iter().zip(b).filter(|(x, y)| x.to_bits() != y.to_bits()).count();
        let t = r.table();
        let ours = r.process(&input, ch);
        if std::env::var_os("SHOW").is_some() {
            let per = t.len() / l;
            for &i in &[1600usize, 1599, 1590, 1500, 1000, 1, 0] {
                let (p, k) = (i % l, i / l);
                let (a, b) = (t[p * per + k], taps[p * per + k]);
                println!("  h[{i}] ours {a:e} trial {b:e} ulps {}", a.to_bits() as i64 - b.to_bits() as i64);
            }
        }
        let worst = ours.iter().zip(&out).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        println!(
            "{n}: L {l} M {m} ch {ch}: taps {}/{} differ, out len {} vs {}, {} differ, worst {worst:e}",
            diff(t, &taps),
            taps.len(),
            ours.len(),
            out.len(),
            diff(&ours, &out)
        );
    }
    Ok(())
}
