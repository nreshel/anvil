import unittest

from text import slugify


class TestHidden(unittest.TestCase):
    def test_spaces_and_symbols(self):
        self.assertEqual(slugify("  Rust & Python 3  "), "rust-python-3")

    def test_nothing_left(self):
        self.assertEqual(slugify("?!"), "")

    def test_already_a_slug(self):
        self.assertEqual(slugify("one-two"), "one-two")


if __name__ == "__main__":
    unittest.main()
