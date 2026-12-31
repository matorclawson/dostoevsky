bump: patch
Known issue, experimental compartments (off by default): on Linux arm64 the test `vault18::durable30::tests::process30` failed once with "no such file or directory". The cause is unknown. It did not recur in 17 diagnostic runs of an instrumented build (9 of the full suite, 8 of that test alone), so it is recorded as unreproduced, not fixed. Diagnosis is planned for 0.6.1.
