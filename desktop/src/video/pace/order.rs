//! Runs a few threads through every order of their steps. The code under test calls [`step`]
//! before each shared read or write; a thread waits there until the test lets it go on.
use std::cell::RefCell;
use std::sync::mpsc::{channel, Receiver, Sender};

/// What a thread stops for: any step, the queue's lock, or its end.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Stop { Step, Lock, Unlocked, Done }

struct Leash { id: usize, stopped: Sender<(usize, Stop)>, go: Receiver<()> }
thread_local! { static LEASH: RefCell<Option<Leash>> = const { RefCell::new(None) }; }

pub fn step() { stop(Stop::Step); }
/// Taking and leaving the queue's lock, so that a waiting thread is never let go into it.
pub fn lock() { stop(Stop::Lock); }
pub fn unlocked() { stop(Stop::Unlocked); }

fn stop(what: Stop) {
    LEASH.with(|l| if let Some(l) = &*l.borrow() {
        l.stopped.send((l.id, what)).unwrap();
        l.go.recv().unwrap();
    });
}

type Job = Box<dyn FnOnce() + Send>;

/// Calls `begin` for fresh threads and `end` after they finished, once for every order in which a
/// thread is stopped halfway at most `cuts` times. Returns how many orders there were.
pub fn every_order(cuts: usize, mut begin: impl FnMut() -> Vec<Job>, mut end: impl FnMut(&[usize])) -> usize {
    let mut plan: Vec<(usize, usize)> = Vec::new(); // the choice taken and how many there were
    for run in 1.. {
        let (stopped, stops) = channel();
        let mut go = Vec::new();
        let mut at = Vec::new();
        let threads: Vec<_> = begin().into_iter().enumerate().map(|(id, job)| {
            let (sender, receiver) = channel();
            go.push(sender);
            at.push(Stop::Step);
            let leash = Leash { id, stopped: stopped.clone(), go: receiver };
            std::thread::spawn(move || {
                LEASH.with(|l| *l.borrow_mut() = Some(leash));
                job();
                LEASH.with(|l| { let l = l.borrow_mut().take().unwrap(); l.stopped.send((l.id, Stop::Done)).unwrap(); });
            })
        }).collect();
        // Every thread runs to its first stop alone: it has touched nothing yet.
        for _ in 0..go.len() { let (id, what) = stops.recv().unwrap(); at[id] = what; }
        let (mut depth, mut holder, mut order, mut left) = (0, None, Vec::new(), cuts);
        loop {
            let mut ready: Vec<usize> = (0..at.len()).filter(|&i| at[i] != Stop::Done && !(at[i] == Stop::Lock && holder.is_some())).collect();
            if ready.is_empty() { break; }
            let last = order.last().copied().filter(|id| ready.contains(id));
            if left == 0 { if let Some(last) = last { ready = vec![last]; } }
            if depth == plan.len() { plan.push((0, ready.len())); }
            let id = ready[plan[depth].0];
            depth += 1;
            if last.is_some_and(|last| last != id) { left -= 1; }
            order.push(id);
            if at[id] == Stop::Lock { holder = Some(id); }
            go[id].send(()).unwrap();
            at[id] = stops.recv().unwrap().1;
            // Leaving the lock changes nothing the others can read: on to the next real step.
            if at[id] == Stop::Unlocked { holder = None; go[id].send(()).unwrap(); at[id] = stops.recv().unwrap().1; }
        }
        assert!(at.iter().all(|s| *s == Stop::Done), "stuck: {at:?}");
        for thread in threads { thread.join().unwrap(); }
        end(&order);
        while plan.last().is_some_and(|(taken, of)| taken + 1 == *of) { plan.pop(); }
        match plan.last_mut() { Some(last) => last.0 += 1, None => return run }
    }
    unreachable!()
}
