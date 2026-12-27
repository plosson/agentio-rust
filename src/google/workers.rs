//! Independent SDK calls can finish after the caller sees an error. Workers
//! own only their request inputs. The caller retains the dependent write.
use super::*;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, mpsc};

pub(super) struct Cancellation(mpsc::Receiver<()>);

impl Cancellation {
    // Dropping the coordinator's sender also wakes a worker in quota backoff.
    pub(super) fn cancelled_during(&self, delay: Duration) -> bool {
        !matches!(
            self.0.recv_timeout(delay),
            Err(mpsc::RecvTimeoutError::Timeout)
        )
    }

    fn cancelled(&self) -> bool {
        !matches!(self.0.try_recv(), Err(mpsc::TryRecvError::Empty))
    }
}

impl Client<'_> {
    pub(super) fn spawn_worker(&self, work: impl FnOnce(&Client) + Send + 'static) -> Result<()> {
        let base = self.base.to_owned();
        let renewal = self.renewal.clone();
        let token = self
            .token
            .as_deref()
            .map(|s| zeroize::Zeroizing::new(s.to_owned()));
        std::thread::Builder::new().spawn(move || {
            work(&Client {
                base: &base,
                renewal,
                token: token.as_ref().map(|s| Cow::Borrowed(s.as_str())),
            });
        })?;
        Ok(())
    }

    // Results arrive in completion order with their original positions.
    // Gmail uses completion order and Chat restores the attachment order.
    pub(super) fn concurrent<T: Send + 'static>(
        &self,
        inputs: &[String],
        work: impl Fn(&Client, &str, &Cancellation) -> Result<T> + Send + Sync + 'static,
    ) -> Result<Vec<(usize, T)>> {
        let jobs = inputs.iter().cloned().enumerate().collect::<VecDeque<_>>();
        let queue = Arc::new(Mutex::new(jobs));
        let work = Arc::new(work);
        let (tx, rx) = mpsc::channel();
        let mut guards = Vec::new();
        for _ in 0..inputs.len().min(8) {
            let (guard, stop) = mpsc::channel();
            guards.push(guard);
            let stop = Cancellation(stop);
            let (tx, queue, work) = (tx.clone(), queue.clone(), work.clone());
            self.spawn_worker(move |client| {
                while !stop.cancelled() {
                    let Some((index, input)) = queue.lock().unwrap().pop_front() else {
                        break;
                    };
                    match work(client, &input, &stop) {
                        Ok(value) => {
                            if tx.send(Ok((index, value))).is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            // Close the queue before reporting failure, without
                            // holding the lock while freeing the remaining inputs.
                            let _pending = std::mem::take(&mut *queue.lock().unwrap());
                            let _ = tx.send(Err(error));
                            break;
                        }
                    }
                }
            })?;
        }
        drop(tx);
        let mut results = Vec::with_capacity(inputs.len());
        for result in rx {
            results.push(result?);
        }
        if results.len() != inputs.len() {
            return Err(Error("API_ERROR", "Google request worker stopped".into()));
        }
        Ok(results)
    }
}

#[test]
fn failure_wakes_backoff_and_stops_queued_work() {
    let client = Client {
        base: "",
        token: None,
        renewal: None,
    };
    let jobs = (0..12).map(|i| i.to_string()).collect::<Vec<_>>();
    let ready = std::sync::Barrier::new(8);
    let (events, observed) = mpsc::channel();
    let result = client.concurrent(&jobs, move |_, id, stop| {
        let index = id.parse::<usize>().unwrap();
        if index >= 8 {
            events.send((index, false)).unwrap();
            return Ok(());
        }
        ready.wait();
        if index == 0 {
            return Err(Error("API_ERROR", "first failure".into()));
        }
        let cancelled = stop.cancelled_during(Duration::from_secs(5));
        events.send((index, cancelled)).unwrap();
        Ok(())
    });
    assert_eq!(result.unwrap_err().1, "first failure");
    let mut exits = observed.into_iter().collect::<Vec<_>>();
    exits.sort();
    assert_eq!(exits, (1..8).map(|i| (i, true)).collect::<Vec<_>>());
}
