"""Unambiguous JSON input for qualification evidence."""
import json
import math


def _object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate evidence JSON key: {key}")
        result[key] = value
    return result


def _constant(value):
    raise ValueError(f"nonfinite evidence JSON number: {value}")


def _float(value):
    number = float(value)
    if not math.isfinite(number):
        _constant(value)
    return number


def loads(raw):
    return json.loads(raw, object_pairs_hook=_object,
                      parse_constant=_constant, parse_float=_float)
