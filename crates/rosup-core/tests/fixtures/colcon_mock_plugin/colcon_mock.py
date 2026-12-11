"""A minimal colcon build plugin for the PyO3 bridge tests.

Build type `mock`: writes share/<pkg>/mock_built holding the sorted names of
the dependency prefixes, and fails when the package is named `mock_fail`.
"""

import pathlib

from colcon_core.task import TaskExtensionPoint


class MockBuildTask(TaskExtensionPoint):

    async def build(self):
        pkg = self.context.pkg
        if pkg.name == 'mock_fail':
            return 3
        share = pathlib.Path(self.context.args.install_base) / 'share' / pkg.name
        share.mkdir(parents=True, exist_ok=True)
        deps = ','.join(sorted(self.context.dependencies))
        (share / 'mock_built').write_text(deps)
        return 0
