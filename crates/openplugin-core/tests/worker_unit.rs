//! Public-API tests for `openplugin_core::worker`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use openplugin_core::worker::{loader, Loader, QueueFull};

const WAIT: Duration = Duration::from_secs(10);

fn settle<T: Send + 'static>(loader: &Loader<T>) {
    assert!(loader.wait_idle(WAIT));
}

#[test]
fn initial_value_until_a_job_finishes() {
    let (_loader, mut slot) = loader(7u32, 2);
    assert_eq!(*slot.get(), 7);
    assert!(!slot.poll());
    assert_eq!(*slot.get(), 7);
}

#[test]
fn job_result_is_picked_up() {
    let (mut loader, mut slot) = loader(0u32, 2);
    loader.submit(|| 42).unwrap();
    settle(&loader);
    // The result is in the ready queue by now or very soon after.
    let start = Instant::now();
    while !slot.poll() {
        assert!(start.elapsed() < WAIT);
        std::thread::yield_now();
    }
    assert_eq!(*slot.get(), 42);
    assert!(!slot.poll());
}

#[test]
fn jobs_apply_in_order_one_per_poll() {
    let (mut loader, mut slot) = loader(0u32, 4);
    for n in 1..=3 {
        loader.submit(move || n).unwrap();
    }
    settle(&loader);
    let mut seen = Vec::new();
    let start = Instant::now();
    while seen.len() < 3 {
        assert!(start.elapsed() < WAIT);
        if slot.poll() {
            seen.push(*slot.get());
        }
    }
    assert_eq!(seen, [1, 2, 3]);
}

#[test]
fn full_job_queue_reports_failure() {
    let (mut loader, _slot) = loader(0u32, 1);
    let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
    // Occupy the worker so the queue cannot drain.
    loader
        .submit(move || {
            let _ = gate_rx.recv();
            1
        })
        .unwrap();
    // Wait until the worker has taken the first job off the queue.
    let start = Instant::now();
    loop {
        if loader.submit(|| 2).is_ok() {
            break;
        }
        assert!(start.elapsed() < WAIT);
        std::thread::yield_now();
    }
    // One running, one queued, capacity 1: the next is refused.
    assert_eq!(loader.submit(|| 3), Err(QueueFull));
    assert_eq!(loader.pending(), 2);
    gate_tx.send(()).unwrap();
}

#[test]
fn panicking_job_is_counted_and_worker_survives() {
    let (mut loader, mut slot) = loader(0u32, 2);
    loader.submit(|| panic!("boom")).unwrap();
    loader.submit(|| 5).unwrap();
    settle(&loader);
    assert_eq!(loader.failed(), 1);
    let start = Instant::now();
    while !slot.poll() {
        assert!(start.elapsed() < WAIT);
    }
    assert_eq!(*slot.get(), 5);
}

struct Tracked {
    audio: Arc<std::sync::Mutex<Option<ThreadId>>>,
    on_audio: Arc<AtomicUsize>,
    total: Arc<AtomicUsize>,
}

impl Drop for Tracked {
    fn drop(&mut self) {
        self.total.fetch_add(1, Ordering::SeqCst);
        if *self.audio.lock().unwrap() == Some(std::thread::current().id()) {
            self.on_audio.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[test]
fn old_values_drop_on_the_worker_not_the_audio_thread() {
    let audio = Arc::new(std::sync::Mutex::new(Some(std::thread::current().id())));
    let on_audio = Arc::new(AtomicUsize::new(0));
    let total = Arc::new(AtomicUsize::new(0));
    let make = {
        let (a, o, t) = (audio.clone(), on_audio.clone(), total.clone());
        move || Tracked { audio: a.clone(), on_audio: o.clone(), total: t.clone() }
    };
    let (mut loader, mut slot) = loader(make(), 4);
    let swaps = 50;
    let mut done = 0;
    while done < swaps {
        let m = make.clone();
        if loader.submit(m).is_err() {
            std::thread::yield_now();
        } else {
            done += 1;
        }
        slot.poll();
    }
    settle(&loader);
    let start = Instant::now();
    while loader.pending() > 0 || slot.poll() {
        assert!(start.elapsed() < WAIT);
    }
    // Keep polling until every result has been applied.
    let start = Instant::now();
    while total.load(Ordering::SeqCst) < swaps && start.elapsed() < WAIT {
        slot.poll();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(on_audio.load(Ordering::SeqCst), 0);
    assert!(total.load(Ordering::SeqCst) >= swaps - 4);
}

#[test]
fn full_return_queue_keeps_old_value_instead_of_dropping() {
    // Capacity 1 and a worker that is busy: the second swap cannot return
    // its old value, so it waits.
    let (mut loader, mut slot) = loader(0u32, 1);
    let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
    loader.submit(|| 1).unwrap();
    let start = Instant::now();
    while !slot.poll() {
        assert!(start.elapsed() < WAIT);
    }
    // Park the worker inside a job so it cannot drain `retired`.
    loader
        .submit(move || {
            let _ = gate_rx.recv();
            2
        })
        .unwrap();
    // Worker may not have drained the first old value yet; either way,
    // a poll never loses or drops a value and never panics.
    for _ in 0..1000 {
        slot.poll();
    }
    gate_tx.send(()).unwrap();
    settle(&loader);
    let start = Instant::now();
    while *slot.get() != 2 {
        slot.poll();
        assert!(start.elapsed() < WAIT);
    }
}

#[test]
fn drop_stops_the_worker_with_jobs_queued() {
    let (mut loader, slot) = loader(0u32, 8);
    for n in 0..8 {
        let _ = loader.submit(move || n);
    }
    drop(loader);
    drop(slot);
}

#[test]
fn an_offline_wait_makes_every_result_live() {
    // More jobs than a queue holds: the results come in as the old values go back.
    let (mut loader, mut slot) = loader(0u32, 1);
    assert!(slot.wait_offline(Duration::ZERO), "nothing was submitted");
    for n in 1..=3 {
        let start = Instant::now();
        while loader
            .submit(move || {
                std::thread::sleep(Duration::from_millis(50));
                n
            })
            .is_err()
        {
            assert!(start.elapsed() < WAIT);
            slot.poll();
            std::thread::yield_now();
        }
    }
    assert!(slot.wait_offline(WAIT));
    assert_eq!(*slot.get(), 3);
    assert!(!slot.poll());

    // Results that `poll` made live are counted too, and a job that panics is not waited for.
    loader.submit(|| 4).unwrap();
    let start = Instant::now();
    while !slot.poll() {
        assert!(start.elapsed() < WAIT);
        std::thread::yield_now();
    }
    let start = Instant::now();
    while loader.submit(|| panic!("a job that fails")).is_err() {
        assert!(start.elapsed() < WAIT);
    }
    assert!(slot.wait_offline(WAIT));
    assert_eq!((*slot.get(), loader.failed()), (4, 1));
}

#[test]
fn an_offline_wait_ends_at_its_limit() {
    let (mut loader, mut slot) = loader(0u32, 2);
    let (go, gate) = std::sync::mpsc::channel::<()>();
    loader.submit(move || gate.recv().map_or(0, |()| 1)).unwrap();
    let start = Instant::now();
    assert!(!slot.wait_offline(Duration::from_millis(60)));
    assert!(start.elapsed() >= Duration::from_millis(60) && start.elapsed() < WAIT);
    assert_eq!(*slot.get(), 0);
    go.send(()).unwrap(); // before the loader is dropped, which waits for the job
    assert!(slot.wait_offline(WAIT));
    assert_eq!(*slot.get(), 1);
}

#[test]
fn a_job_submitted_during_an_offline_wait_is_waited_for() {
    let (mut loader, mut slot) = loader(0u32, 2);
    let (go, gate) = std::sync::mpsc::channel::<()>();
    loader.submit(move || gate.recv().map_or(0, |()| 1)).unwrap();
    let waiting = std::thread::spawn(move || (slot.wait_offline(WAIT), *slot.get()));
    std::thread::sleep(Duration::from_millis(20));
    loader.submit(|| 2).unwrap();
    go.send(()).unwrap();
    assert_eq!(waiting.join().unwrap(), (true, 2));
}
