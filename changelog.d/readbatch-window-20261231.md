bump: patch
`read_batch` in the native clients asks for fewer records once their size shows the 8 MiB bound is near, so large records are no longer read only to be discarded.
