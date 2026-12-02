use crate::Report;

mod array;
mod buffer;
mod buffer_transfer;
mod map;
mod vec;

pub(crate) use vec::pop_batch as locked_pop_batch;

pub fn run(report: &mut Report) {
    vec::run(report);
    array::run(report);
    buffer::run(report);
    buffer_transfer::run(report);
    map::run(report);
}
