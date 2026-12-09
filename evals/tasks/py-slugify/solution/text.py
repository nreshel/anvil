import re


def slugify(title):
    """A title as a URL slug: 'Hello, World!' becomes 'hello-world'.

    Lowercase; the words (runs of letters and digits) joined by '-';
    everything else dropped.
    """
    return "-".join(re.findall(r"[a-z0-9]+", title.lower()))
