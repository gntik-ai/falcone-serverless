"""Plain settings must survive componentize-py's environment reset before calls."""
import contextlib
import io
import json
import os
import types
import unittest
from unittest.mock import patch

import builder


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
                with patch.dict('sys.modules', modules), patch.dict(os.environ, {}, clear=True), \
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


if __name__ == '__main__':
    unittest.main()
