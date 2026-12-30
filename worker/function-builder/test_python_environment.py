"""Plain settings must survive componentize-py's environment reset before calls."""
import contextlib
import io
import json
import os
import struct
import sys
import time
import types
import unittest
from unittest.mock import patch

import builder
import clock_fixture


class PythonEnvironmentTests(unittest.TestCase):
    def test_plain_settings_are_restored_before_every_call(self):
        # Exercise the generated adapter with synthetic WIT bindings, as in
        # test_builder.py; no compiler, registry, or running service is needed.
        exports = types.ModuleType('wit_world.exports')
        exports.Handler = object
        world = types.ModuleType('wit_world')
        world.exports = exports
        handler = types.ModuleType('wit_world.exports.handler')
        handler.HandlerError_Failed = lambda message: message
        bindings = types.ModuleType('componentize_py_types')
        bindings.Err = Exception
        imports = types.ModuleType('wit_world.imports')
        imports.logging = types.SimpleNamespace(
            Level=types.SimpleNamespace(INFO='info'), log=lambda *args: None)
        imports.clock = clock_fixture.bindings()

        for is_class in (False, True):
            with self.subTest(entrypoint='Handler' if is_class else 'main'):
                source = types.ModuleType('source')

                def main(params):
                    result = {'greeting': os.environ.get('GREETING', 'missing')}
                    if params.get('remove'):
                        os.environ.pop('GREETING', None)
                    else:
                        os.environ['GREETING'] = 'changed by previous call'
                    return result

                class SourceHandler:
                    def handle(self, params):
                        return json.dumps(main(json.loads(params))).encode()

                source.main = main
                source.Handler = SourceHandler
                modules = {
                    'source': source, 'wit_world': world,
                    'wit_world.exports': exports,
                    'wit_world.exports.handler': handler,
                    'componentize_py_types': bindings,
                    'wit_world.imports': imports,
                }
                with clock_fixture.restored_time(), patch.dict('sys.modules', modules), \
                        patch.dict(os.environ, {}, clear=True), \
                        contextlib.redirect_stdout(io.StringIO()), \
                        contextlib.redirect_stderr(io.StringIO()):
                    namespace = {}
                    exec(compile(builder.wrapper('main', is_class,
                                 {'GREETING': 'Good evening'}, use_logging=False),
                                 '<trusted-wrapper>', 'exec'), namespace)
                    self.assertEqual(os.environ['GREETING'], 'Good evening')
                    # componentize-py clears environ after module initialization
                    # before taking its snapshot; the host supplies no settings.
                    os.environ.clear()
                    adapter = namespace['Handler']()
                    for params in (b'{}', b'{"remove":true}', b'{}'):
                        self.assertEqual(
                            json.loads(adapter.handle(params)),
                            {'greeting': 'Good evening'},
                            'Each call must restore plain settings after snapshot '
                            'initialization or an earlier call changed/removed them')

    def test_time_is_read_from_the_worker_only_during_a_call(self):
        exports = types.ModuleType('wit_world.exports')
        exports.Handler = object
        world = types.ModuleType('wit_world')
        world.exports = exports
        handler = types.ModuleType('wit_world.exports.handler')
        handler.HandlerError_Failed = lambda message: message
        bindings = types.ModuleType('componentize_py_types')
        bindings.Err = Exception
        readings = {'utc': 1_798_633_800_123, 'steady': 7}
        imports = types.ModuleType('wit_world.imports')
        imports.logging = types.SimpleNamespace(
            Level=types.SimpleNamespace(INFO='info'), log=lambda *args: None)
        imports.clock = clock_fixture.bindings(readings)
        source = types.ModuleType('source')

        def main(params):
            import datetime
            millis = lambda value: round(value.replace(tzinfo=datetime.timezone.utc).timestamp() * 1000)
            return {'utc': [time.time_ns() // 1_000_000, round(time.time() * 1000),
                            millis(datetime.datetime.now()), millis(datetime.datetime.today()),
                            millis(datetime.datetime.now(datetime.timezone.utc))],
                    'today': str(datetime.date.today()), 'year': time.gmtime().tm_year,
                    'steady': [time.monotonic_ns(), time.perf_counter_ns()]}

        source.main = main
        modules = {'source': source, 'wit_world': world, 'wit_world.exports': exports,
                   'wit_world.exports.handler': handler, 'componentize_py_types': bindings,
                   'wit_world.imports': imports}
        with clock_fixture.restored_time(), patch.dict('sys.modules', modules), \
                contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            namespace = {}
            exec(compile(builder.wrapper('main', False, use_logging=False), '<trusted-wrapper>', 'exec'),
                 namespace)
            # While the component is built no time is read, so none is kept in it.
            self.assertEqual((time.time(), time.monotonic()), (0, 0))
            adapter = namespace['Handler']()
            for utc in (1_798_633_800_123, 1_798_637_400_456):
                readings.update(utc=utc, steady=readings['steady'] + 5)
                self.assertEqual(json.loads(adapter.handle(b'{}')), {
                    'utc': [utc] * 5, 'today': '2026-12-30', 'year': 2026,
                    'steady': [readings['steady'] * 1_000_000] * 2})
                self.assertEqual(time.time(), 0)

    def test_zoneinfo_imported_after_the_wrapper_works_with_the_current_time(self):
        exports = types.ModuleType('wit_world.exports')
        exports.Handler = object
        world = types.ModuleType('wit_world')
        world.exports = exports
        handler = types.ModuleType('wit_world.exports.handler')
        handler.HandlerError_Failed = lambda message: message
        bindings = types.ModuleType('componentize_py_types')
        bindings.Err = Exception
        imports = types.ModuleType('wit_world.imports')
        imports.logging = types.SimpleNamespace(
            Level=types.SimpleNamespace(INFO='info'), log=lambda *args: None)
        imports.clock = clock_fixture.bindings({'utc': 1_798_633_800_000, 'steady': 7})
        source = types.ModuleType('source')
        modules = {'source': source, 'wit_world': world, 'wit_world.exports': exports,
                   'wit_world.exports.handler': handler, 'componentize_py_types': bindings,
                   'wit_world.imports': imports}
        with clock_fixture.restored_time(), patch.dict('sys.modules', modules), \
                contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            # As in a new guest: neither zoneinfo nor its C module has been imported.
            for name in [name for name in sys.modules
                         if name.partition('.')[0] in ('zoneinfo', '_zoneinfo')]:
                del sys.modules[name]
            def main(params):
                import datetime
                import zoneinfo

                class Fixed(datetime.tzinfo):
                    def utcoffset(self, value):
                        return datetime.timedelta(hours=1)

                    def dst(self, value):
                        return datetime.timedelta()

                # A zone built from data, so the test does not depend on installed tzdata.
                data = (b'TZif' + bytes(16) + struct.pack('>6l', 0, 0, 0, 0, 1, 4)
                        + struct.pack('>lbb', 3600, 0, 0) + b'CET\0')
                zone = zoneinfo.ZoneInfo.from_file(io.BytesIO(data), key='Test/Zone')
                return [datetime.datetime.now(zone).isoformat(),
                        datetime.datetime.now(Fixed()).isoformat()]

            source.main = main
            namespace = {}
            exec(compile(builder.wrapper('main', False, use_logging=False), '<trusted-wrapper>', 'exec'),
                 namespace)
            self.assertEqual(json.loads(namespace['Handler']().handle(b'{}')),
                             ['2026-12-30T13:30:00+01:00'] * 2)


if __name__ == '__main__':
    unittest.main()
