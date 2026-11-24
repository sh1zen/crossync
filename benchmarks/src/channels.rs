use crate::{BATCH, FAST, Report, SIZE, case};
use crossbeam_channel::{Receiver, Sender};
use crossync::channels::mpmc::Mpmc;
use std::hint::black_box;

fn populated() -> Mpmc<usize> {
    let channel = Mpmc::new();
    channel.send(1).unwrap();
    channel
}

fn beam_populated() -> (Sender<usize>, Receiver<usize>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    tx.send(1).unwrap();
    (tx, rx)
}

pub fn run(report: &mut Report) {
    let mut component = report.component("Mpmc");
    case!(component, "new", "unbounded channel, construct and drop", repeat(BATCH),
        || () => |_, _| Mpmc::<usize>::new(),
        "Crossbeam channel", || () => |_, _| crossbeam_channel::unbounded::<usize>());
    case!(component, "bounded", "256-slot channel, construct and drop", repeat(BATCH),
        || () => |_, _| Mpmc::<usize>::bounded(SIZE),
        "Crossbeam channel", || () => |_, _| crossbeam_channel::bounded::<usize>(SIZE));
    case!(component, "bounded", "one-slot channel, construct and drop", repeat(BATCH),
        || () => |_, _| Mpmc::<usize>::bounded(1),
        "Crossbeam channel", || () => |_, _| crossbeam_channel::bounded::<usize>(1));
    case!(component, "bounded + send + try_recv + drop", "one-slot channel, full lifecycle", repeat(BATCH),
    || () => |_, i| {
        let channel = black_box(Mpmc::bounded(1));
        channel.send(i).unwrap();
        channel.try_recv().unwrap()
    },
    "Crossbeam channel", || () => |_, i| {
        let (tx, rx) = black_box(crossbeam_channel::bounded(1));
        tx.try_send(i).unwrap();
        rx.try_recv().unwrap()
    });
    case!(component, "send + try_recv", "unbounded channel, first value", batch(BATCH),
    Mpmc::new => |a, i| { a.send(i).unwrap(); a.try_recv().unwrap() },
    "Crossbeam channel", crossbeam_channel::unbounded => |(tx, rx), i| {
        tx.try_send(i).unwrap();
        rx.try_recv().unwrap()
    });
    case!(component, "send + try_recv", "one-slot channel, first value", batch(BATCH),
    || Mpmc::bounded(1) => |a, i| { a.send(i).unwrap(); a.try_recv().unwrap() },
    "Crossbeam channel", || crossbeam_channel::bounded(1) => |(tx, rx), i| {
        tx.try_send(i).unwrap();
        rx.try_recv().unwrap()
    });
    case!(component, "send", "unbounded channel, 100,000 successful sends", repeat(FAST),
        Mpmc::new => |a, i| a.send(i).unwrap(),
        "Crossbeam try_send", crossbeam_channel::unbounded => |(tx, _), i| tx.try_send(i).unwrap());
    case!(component, "send", "bounded channel full, return unsent value", repeat(FAST),
        || { let a = Mpmc::bounded(1); a.send(0usize).unwrap(); a } =>
            |a, i| a.send(i).unwrap_err(),
        "Crossbeam try_send", || {
            let (tx, rx) = crossbeam_channel::bounded(1);
            tx.try_send(0usize).unwrap();
            (tx, rx)
        } => |(tx, _), i| tx.try_send(i).unwrap_err().into_inner());
    case!(component, "try_recv", "queued value", batch(BATCH),
        populated => |a, _| a.try_recv().unwrap(),
        "Crossbeam channel", beam_populated => |(_, rx), _| rx.try_recv().unwrap());
    case!(component, "try_recv", "empty open channel", repeat(FAST),
        Mpmc::<usize>::new => |a, _| a.try_recv(),
        "Crossbeam channel", crossbeam_channel::unbounded::<usize> => |(_, rx), _| rx.try_recv().ok());
    case!(component, "try_recv", "empty after close and drain", repeat(FAST),
        || {
            let channel = populated();
            channel.close();
            assert_eq!(channel.recv(), Some(1));
            channel
        } => |a, _| a.try_recv(),
        "Crossbeam channel", || {
            let (tx, rx) = beam_populated();
            drop(tx);
            assert_eq!(rx.recv(), Ok(1));
            rx
        } => |a, _| a.try_recv().ok());
    case!(component, "recv", "queued value, no blocking", batch(BATCH),
        populated => |a, _| a.recv().unwrap(),
        "Crossbeam channel", beam_populated => |(_, rx), _| rx.recv().unwrap());
    case!(component, "close", "close empty channel without waiters", batch(BATCH),
        Mpmc::<usize>::new => |a, _| a.close());
    case!(component, "close", "close a previously used, drained unbounded channel without waiters", batch(BATCH),
        || {
            let channel = populated();
            assert_eq!(channel.try_recv(), Some(1));
            channel
        } => |a, _| a.close());
    case!(component, "Clone::clone", "clone and drop a live bidirectional handle", repeat(FAST),
        Mpmc::<usize>::new => |a, _| a.clone(),
        "Crossbeam sender + receiver", crossbeam_channel::unbounded::<usize> =>
            |(tx, rx), _| (tx.clone(), rx.clone()));
    case!(component, "Drop::drop", "last handle to an empty unbounded channel", batch(BATCH),
        || Some(Mpmc::<usize>::new()) => |a, _| drop(a.take()),
        "Crossbeam sender + receiver", || Some(crossbeam_channel::unbounded::<usize>()) => |a, _| drop(a.take()));
    case!(component, "send + try_recv", "unbounded channel, first 4 KiB message", batch(32),
    Mpmc::new => |channel, i| {
        channel.send(black_box([i as u64; 512])).unwrap();
        channel.try_recv().unwrap()
    },
    "Crossbeam channel", crossbeam_channel::unbounded => |(tx, rx), i| {
        tx.try_send(black_box([i as u64; 512])).unwrap();
        rx.try_recv().unwrap()
    });
}
