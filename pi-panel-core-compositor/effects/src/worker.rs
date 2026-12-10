//! Painting off the compositor's thread.
//!
//! Some pictures take long to draw: frost frames (tens of ms on a Pi 4) and
//! the lights' artwork (resvg, longer still).  The compositor runs one
//! thread, and blocking it stalls every app's frames and input, so the
//! engine hands such jobs to a worker thread and takes the result on a later
//! tick.  Tests and effects-preview paint in line instead, so that what they
//! see is exact and immediate.

use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};

enum Inner<J, F> {
    Inline { paint: Box<dyn FnMut(J) -> F>, ready: Option<F> },
    Thread { jobs: Sender<J>, results: Receiver<F> },
}

pub struct Worker<J, F> {
    inner: Inner<J, F>,
    busy: bool,
}

impl<J: Send + 'static, F: Send + 'static> Worker<J, F> {
    /// `threaded`: a thread named `name` runs `paint`; otherwise submit
    /// runs it at once.
    pub fn new<P>(name: &str, threaded: bool, mut paint: P) -> Worker<J, F>
    where
        P: FnMut(J) -> F + Send + 'static,
    {
        let inner = if threaded {
            let (jobs, job_rx) = channel::<J>();
            let (result_tx, results) = channel::<F>();
            std::thread::Builder::new()
                .name(name.into())
                .spawn(move || {
                    // Ends when the Worker (the sender) is dropped.
                    while let Ok(mut job) = job_rx.recv() {
                        // Only the latest job matters.
                        while let Ok(next) = job_rx.try_recv() {
                            job = next;
                        }
                        if result_tx.send(paint(job)).is_err() {
                            break;
                        }
                    }
                })
                .expect("worker thread");
            Inner::Thread { jobs, results }
        } else {
            Inner::Inline { paint: Box::new(paint), ready: None }
        };
        Worker { inner, busy: false }
    }

    /// Still painting a job?
    pub fn busy(&self) -> bool {
        self.busy
    }

    /// Hand over a job.  False (and the job dropped) while the last one is
    /// still being painted: ask again once poll() has delivered.
    pub fn submit(&mut self, job: J) -> bool {
        if self.busy {
            return false;
        }
        match &mut self.inner {
            Inner::Inline { paint, ready } => *ready = Some(paint(job)),
            Inner::Thread { jobs, .. } => {
                if jobs.send(job).is_err() {
                    return false;
                }
            }
        }
        self.busy = true;
        true
    }

    /// The finished result, if any.
    pub fn poll(&mut self) -> Option<F> {
        let result = match &mut self.inner {
            Inner::Inline { ready, .. } => ready.take(),
            Inner::Thread { results, .. } => match results.try_recv() {
                Ok(f) => Some(f),
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => None,
            },
        };
        self.busy = false;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::Worker;

    #[test]
    fn inline_and_threaded_agree() {
        for threaded in [false, true] {
            let mut w = Worker::new("test", threaded, |n: u32| n * 2);
            assert!(w.submit(21));
            assert!(!w.submit(1), "busy until polled");
            let mut got = None;
            for _ in 0..1000 {
                got = w.poll();
                if got.is_some() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert_eq!(got, Some(42));
            assert!(!w.busy());
        }
    }
}
