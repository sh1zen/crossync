# Benchmark experiments

- **SpinCell.** Retrying reader CAS collisions slowed the eight-worker mixed workload by 10.9%. Keeping the writer reservation cut maximum writer wait but more than doubled the time for a four-worker mixed workload.
- **WatchGuardMut.** Shrinking the guard from 24 to 16 bytes sped up downcasts. One design doubled overflow-lock storage. Another preserved that footprint but made large array resets slower.
- **Other experiments.** Caching integer loads matched native atomic reads in isolation but slowed mixed callback access. Array traversal, buffer reservations, vector resets, and lock polling also failed the no-regression requirement.
