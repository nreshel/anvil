def mean(values):
    """The average of `values`."""
    return sum(values) / len(values)


def median(values):
    """The middle value of `values`; for an even count, the mean of the two middle ones."""
    ordered = sorted(values)
    middle = len(ordered) // 2
    if len(ordered) % 2 == 0:
        return (ordered[middle - 1] + ordered[middle]) / 2
    return ordered[middle]
