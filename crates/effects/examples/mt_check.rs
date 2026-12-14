//! Replays MTConvolver blocks captured from the trial (conv_hook.py,
//! `enter_mt`/`leave_mt` plus the two plans) through `MtConvolver`:
//! `mt_check DIR MT_CALLS LEAD CALLS [HEAD_PLAN]` — LEAD silent samples
//! first (to put call 0 on the trial's tail grid), then CALLS calls
//! compared. The impulses join plan HEAD_PLAN (default 0) and the next; the
//! routes, inputs and outputs come from the head plan's JSON. MT_VERBOSE
//! names the first call that differs. A record with no outputs is a call
//! the capture missed, its input filled in: it runs and is not compared.
use effects::mtconvolver::MtConvolver;

fn floats(b: &[u8]) -> Vec<f32> {
    b.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = std::env::args().collect();
    let [_, dir, file, lead, count, ..] = a.as_slice() else {
        return Err("usage: mt_check DIR MT_CALLS LEAD CALLS [HEAD_PLAN]".into());
    };
    let lead: usize = lead.parse()?;
    let count: usize = count.parse()?;
    let hp: usize = a.get(5).map(|v| v.parse()).transpose()?.unwrap_or(0);
    let ir = |plan: usize, k: usize| std::fs::read(format!("{dir}/plan_{plan}_ir{k}.f32")).map(|b| floats(&b));
    // The plan JSON's "routes": [[in, out, impulse, gain], ...].
    let json = std::fs::read_to_string(format!("{dir}/plan_{hp}.json"))?;
    let body = &json[json.find("\"routes\": [").ok_or("the plan has no routes")? + 11..];
    let nums: Vec<f64> = body[..body.find("]]").ok_or("the routes do not close")?]
        .split(|ch: char| !(ch.is_ascii_digit() || ch == '.' || ch == '-' || ch == 'e'))
        .filter(|t| !t.is_empty())
        .map(str::parse)
        .collect::<Result<_, _>>()?;
    let routes: Vec<(usize, usize, usize, f32)> =
        nums.chunks(4).map(|r| (r[0] as usize, r[1] as usize, r[2] as usize, r[3] as f32)).collect();
    let (ni, no, nk) = routes.iter().fold((0, 0, 0), |(i, o, k), r| (i.max(r.0 + 1), o.max(r.1 + 1), k.max(r.2 + 1)));
    let impulses: Vec<Vec<f32>> =
        (0..nk).map(|k| Ok([ir(hp, k)?, ir(hp + 1, k)?].concat())).collect::<std::io::Result<_>>()?;
    let mut c = MtConvolver::new(64, &impulses, &routes, ni, no)?;
    let silence = vec![0.0f32; 64];
    for _ in 0..lead / 64 {
        let ins: Vec<&[f32]> = Vec::from_fn(ni, |_| &silence[..]);
        let mut scratch = vec![vec![0.0f32; 64]; no];
        let mut outs: Vec<&mut [f32]> = scratch.iter_mut().map(Vec::as_mut_slice).collect();
        c.process_add(&ins, &mut outs);
    }
    let b = std::fs::read(format!("{dir}/{file}"))?;
    let u = |i: usize| b.get(i..).and_then(|b| b.first_chunk::<4>()).map_or(0, |c| u32::from_le_bytes(*c) as usize);
    let (mut i, mut call) = (0, 0);
    let (mut exact, mut total, mut worst) = (0, 0, 0f32);
    while i < b.len() && call < count {
        let (cin, lin) = (u(i), u(i + 4));
        i += 8;
        let ins: Vec<Vec<f32>> = (0..cin).map(|k| floats(&b[i + k * lin * 4..i + (k + 1) * lin * 4])).collect();
        i += cin * lin * 4;
        let (cout, lout) = (u(i), u(i + 4));
        i += 12;
        let mut outs: Vec<Vec<f32>> = (0..cout).map(|k| floats(&b[i + k * lout * 4..i + (k + 1) * lout * 4])).collect();
        i += cout * lout * 4;
        let want: Vec<Vec<f32>> = (0..cout).map(|k| floats(&b[i + k * lout * 4..i + (k + 1) * lout * 4])).collect();
        i += cout * lout * 4;
        let iref: Vec<&[f32]> = ins.iter().map(Vec::as_slice).collect();
        if cout == 0 {
            // A call the capture missed, its input filled in: run, no compare.
            let mut scratch = vec![vec![0.0f32; lin]; no];
            let mut oref: Vec<&mut [f32]> = scratch.iter_mut().map(Vec::as_mut_slice).collect();
            c.process_add(&iref, &mut oref);
            call += 1;
            continue;
        }
        let mut oref: Vec<&mut [f32]> = outs.iter_mut().map(Vec::as_mut_slice).collect();
        c.process_add(&iref, &mut oref);
        let mut call_worst = 0f32;
        for (g, w) in outs.iter().flatten().zip(want.iter().flatten()) {
            total += 1;
            if g.to_bits() == w.to_bits() {
                exact += 1;
            }
            call_worst = call_worst.max((g - w).abs());
        }
        // MT_VERBOSE: each call's worst difference until the first mismatch.
        if std::env::var_os("MT_VERBOSE").is_some() && worst == 0.0 && call_worst > 0.0 {
            println!("first mismatch at call {call}: worst {call_worst:e}");
        }
        worst = worst.max(call_worst);
        call += 1;
    }
    println!("{call} calls: {exact}/{total} samples exact, worst {worst:e}");
    Ok(())
}
