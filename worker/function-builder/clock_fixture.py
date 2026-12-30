"""Synthetic `falcone:host/clock` bindings for tests that run the generated Python wrapper."""
import contextlib
import sys
import time
import types
from unittest.mock import patch


def bindings(readings=None):
    """What componentize-py generates for the clock; `readings` is {'utc': ms, 'steady': ms}."""
    readings = readings if readings is not None else {'utc': 1_798_633_800_123, 'steady': 7}
    kinds = types.SimpleNamespace(UTC='utc', STEADY='steady')
    return types.SimpleNamespace(ClockKind=kinds, now=lambda kind: readings[kind])


@contextlib.contextmanager
def restored_time():
    """The wrapper replaces functions of `time` and the `datetime` module for its whole guest;
    put this process's own back afterwards."""
    with patch.multiple(time, **{name: value for name, value in vars(time).items()
                                 if callable(value) and not name.startswith('_')}), \
            patch.dict(sys.modules):
        yield
