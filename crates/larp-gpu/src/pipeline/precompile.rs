//! `larp precompile`: builds every pipeline listed in `created-pipelines.bin`
//! outside the game into the host pipeline blob cache, with a live console
//! progress bar. Resumable at any point (already-cached blobs are skipped).

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use super::make::Pending;

/// Summary of an offline precompile run.
pub struct Done {
    pub pipelines: usize,
    pub compiled: u64,
    pub cached: u64,
    pub seconds: f64,
}

/// Precompiles all listed pipelines on `jobs` worker threads (compute first, then graphics).
pub fn pipelines(jobs: usize) -> Result<Done, String> {
    let began = Instant::now();
    crate::host::host().ok_or("no host D3D12 device")?;
    let dir = super::blobs::dir().ok_or("no pipeline cache folder configured")?;
    eprintln!("precompile: cache dir {}", dir.display());

    let list = super::created::list();
    if list.is_empty() {
        return Err("created-pipelines.bin is empty or missing; launch the game once first".to_owned());
    }

    // Order: compute pipelines first (fewest, fastest), then graphics pipelines.
    let mut order: Vec<usize> = (0..list.len()).collect();
    order.sort_by_key(|&i| {
        let compute = list[i].shaders.iter().all(|(stage, _)| *stage == "compute");
        (!compute, i)
    });

    let bytes = super::created::container_bytes();
    let mut stored = super::created::ListedShaders::new(&bytes);
    let with_quad = super::created::quads();
    let mut todo: Vec<Arc<Pending>> = Vec::with_capacity(order.len());
    for i in order {
        let l = &list[i];
        let shaders: Option<Vec<_>> = l.shaders.iter().map(|(stage, hash)| stored.resolve(stage, hash)).collect();
        let Some(shaders) = shaders else { continue };
        let p = Arc::new(Pending::new(shaders, l.graphics()));
        if p.graphics.is_some() && with_quad.contains(p.key()) {
            todo.push(Arc::new(Pending::quad_of(&p)));
        }
        todo.push(p);
    }
    drop(stored);
    drop(bytes);

    let total = todo.len();
    let todo: Vec<std::sync::Mutex<Option<Arc<Pending>>>> =
        todo.into_iter().map(|p| std::sync::Mutex::new(Some(p))).collect();

    let [made0, loaded0, passed0] = counts();
    let next = AtomicUsize::new(0);
    let finished = AtomicBool::new(false);
    let worker_count = jobs.max(1);

    std::thread::scope(|s| {
        s.spawn(|| {
            bar("pipelines", total, || next.load(Relaxed).min(total), &finished, || {
                let [m, l, p] = counts();
                format!("  compiled {}, cached {}", m - made0, l - loaded0 + p - passed0)
            });
        });
        let workers: Vec<_> = (0..worker_count)
            .map(|_| {
                s.spawn(|| {
                    while let Some(slot) = todo.get(next.fetch_add(1, Relaxed)) {
                        let p = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
                        if let Some(p) = p {
                            p.make_for_precompile();
                            drop(p);
                        }
                    }
                })
            })
            .collect();
        for w in workers {
            let _ = w.join();
        }
        finished.store(true, Relaxed);
    });

    super::blobs::end();
    // The plan-feed meter is out of band (it never changed a plan or a DXIL);
    // printed here so it sits beside the run's final line.
    println!("{}", super::host::plan_feed_summary());
    let [made, loaded, passed] = counts();
    Ok(Done {
        pipelines: total,
        compiled: made - made0,
        cached: loaded - loaded0 + passed - passed0,
        seconds: began.elapsed().as_secs_f64(),
    })
}

fn counts() -> [u64; 3] {
    use super::blobs::{LOADED, MADE, PASSED_OVER};
    [MADE.load(Relaxed), LOADED.load(Relaxed), PASSED_OVER.load(Relaxed)]
}

fn bar(what: &str, total: usize, done: impl Fn() -> usize, finished: &AtomicBool, extra: impl Fn() -> String) {
    let began = Instant::now();
    loop {
        let end = finished.load(Relaxed);
        let n = if end { total } else { done() };
        let secs = began.elapsed().as_secs_f64().max(0.001);
        let rate = n as f64 / secs;
        let left = if rate > 0.0 { (total.saturating_sub(n)) as f64 / rate } else { 0.0 };
        eprint!("\r{}", line(what, n, total, rate, left, &extra()));
        let _ = std::io::stderr().flush();
        if end {
            eprintln!();
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn line(what: &str, n: usize, total: usize, rate: f64, left: f64, extra: &str) -> String {
    const WIDTH: usize = 30;
    let filled = (n * WIDTH).checked_div(total).unwrap_or(WIDTH);
    let left = left as u64;
    format!(
        "{what:<9} [{}{}] {n}/{total}  {rate:.0}/s  ETA {}:{:02}:{:02}{extra}   ",
        "#".repeat(filled),
        ".".repeat(WIDTH - filled),
        left / 3600,
        left / 60 % 60,
        left % 60
    )
}
