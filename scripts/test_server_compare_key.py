"""Tests of the key forms that server_compare's 31-byte-key case reads, made of bytes: no openssl command is run.
From the repository root: make test-scripts"""
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import server_compare  # noqa: E402

# What follows the scalar in a SEC1 key that names its curve: [0] the curve, [1] the public key (any bytes will do).
CURVE = bytes([0xA0, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07])
TAIL = CURVE + bytes([0xA1, 0x44]) + bytes(range(68))
SCALAR = bytes(range(1, 32))  # 31 bytes: the scalar without its leading zero


def sec1(scalar, tail=TAIL):
    inner = bytes([0x02, 0x01, 0x01, 0x04, len(scalar)]) + scalar + tail
    return bytes([0x30, len(inner)]) + inner


class ShortScalarForms(unittest.TestCase):
    def test_the_two_ways_a_key_with_a_leading_zero_is_written_give_the_same_two_files(self):
        openssl = sec1(b"\0" + SCALAR)  # 04 20 00 ...
        libressl = sec1(SCALAR)  # 04 1f ...
        want = (sec1(b"\0" + SCALAR), sec1(SCALAR))
        self.assertEqual(server_compare.short_scalar_forms(openssl), want)
        self.assertEqual(server_compare.short_scalar_forms(libressl), want)

    def test_a_key_whose_scalar_does_not_begin_with_zero_is_passed_over(self):
        self.assertIsNone(server_compare.short_scalar_forms(sec1(bytes([1]) + SCALAR)))
        # LibreSSL leaves out every leading zero: a scalar of 30 bytes is a key with two, not the one this case wants.
        self.assertIsNone(server_compare.short_scalar_forms(sec1(SCALAR[1:])))

    def test_a_key_that_is_not_what_it_says_it_is_is_refused(self):
        good = sec1(SCALAR)
        for what, der in (
            ("empty", b""),
            ("cut short in the scalar", good[:20]),
            ("cut short in the tail", good[:-1]),
            ("longer than its length says", good + b"\0"),
            ("a length that is wrong", bytes([good[0], good[1] - 1]) + good[2:]),
            ("not a sequence", bytes([0x31]) + good[1:]),
            ("a long form length", bytes([0x30, 0x81, len(good) - 2]) + good[2:]),
            ("not version 1", good[:4] + bytes([2]) + good[5:]),
            ("a scalar of 33 bytes", sec1(b"\0\0" + SCALAR)),
        ):
            with self.subTest(what):
                with self.assertRaises(server_compare.CannotCompare):
                    server_compare.short_scalar_forms(der)

    def test_a_key_whose_full_form_would_not_fit_one_length_byte_is_refused(self):
        # LibreSSL's form, 127 bytes inside its sequence: it fits, and with the zero byte put back it is 128, which does
        # not.
        key = sec1(SCALAR, TAIL + bytes(9))
        self.assertEqual(key[1], 127)
        with self.assertRaises(server_compare.CannotCompare):
            server_compare.short_scalar_forms(key)


if __name__ == "__main__":
    unittest.main()
