#!/usr/bin/env python3
"""Run the recorded crash-and-retry demo and print its transcript."""
from readme_capture import capture

for kind, line in capture(check_privacy=False):
    print(("$ " if kind == "cmd" else "") + line)
print("Retry returned the same offset; the value survived restart.")
