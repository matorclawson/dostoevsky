bump: patch
Known issue, experimental compartments (off by default): on Linux arm64 the test `vault18::durable30::tests::process30` failed once with "no such file or directory". The cause is unknown. It did not recur in 17 serial runs of an instrumented build, so it is recorded as unreproduced, not fixed. Diagnosis is planned for 0.6.1.
