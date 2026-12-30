# Measuring fno overhead in target phases (retired)

**You cannot run this measurement any more.** The script that took it was Python, and it left with the Python runtime. No replacement exists.

The result stays on record. On 2026-05-14, `fno` commands took 0.22% of the time of a target phase, measured over eight sessions. [The overhead measurement](../architecture/fno-overhead-measurement.md) has the method, the decision and its limits. That number describes the Python command line. It says nothing about the Rust binaries.

To see what fno costs your machine today, run `fno doctor footprint`. It measures processor use, process count and spawn rate. [Machine footprint](../architecture/machine-footprint.md) explains the output.
