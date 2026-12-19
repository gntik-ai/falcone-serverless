"""Bind the reviewed JSON transform to the generated function-world handler."""
from wit_world import exports
from handler import Handler as JsonTransform


class Handler(JsonTransform, exports.Handler):
    pass
