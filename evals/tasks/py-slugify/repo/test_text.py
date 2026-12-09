import unittest

from text import slugify


class TestSlugify(unittest.TestCase):
    def test_example(self):
        self.assertEqual(slugify("Hello, World!"), "hello-world")

    def test_one_word(self):
        self.assertEqual(slugify("Rust"), "rust")


if __name__ == "__main__":
    unittest.main()
