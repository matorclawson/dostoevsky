"""Sample macOS host memory pressure and swap; transient peaks may be missed."""
from decimal import Decimal
import os
import re
import subprocess


def parse_pressure(text):
    m = re.search(r'^System-wide memory free percentage:\s*(\d+)%\s*$', text, re.MULTILINE)
    if not m or not 0 <= int(m.group(1)) <= 100:
        raise ValueError('invalid memory_pressure output')
    return int(m.group(1))


def parse_swap(text):
    m = re.search(r'\bused\s*=\s*(\d+(?:\.\d+)?)\s*([KMGT])\b', text)
    if not m:
        raise ValueError('invalid swap usage output')
    factor = {'K':1024, 'M':1024**2, 'G':1024**3, 'T':1024**4}[m.group(2)]
    return int(Decimal(m.group(1)) * factor)


def snapshot():
    env = dict(os.environ, LC_ALL='C')
    def output(*cmd):
        return subprocess.run(cmd, capture_output=True, text=True, check=True, timeout=10, env=env).stdout
    return {'free_percent':parse_pressure(output('/usr/bin/memory_pressure', '-Q')),
            'swap_used_bytes':parse_swap(output('/usr/sbin/sysctl', '-n', 'vm.swapusage'))}
