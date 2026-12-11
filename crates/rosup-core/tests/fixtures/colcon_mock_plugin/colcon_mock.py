"""A minimal colcon build plugin for the PyO3 bridge tests.

Build type `mock`: writes share/<pkg>/mock_built holding the sorted names of
the dependency prefixes, and share/<pkg>/mock_workspace holding the sorted
names of the packages its augmentation extension saw. It fails when the
package is named `mock_fail`.
"""

import pathlib

from colcon_core.package_augmentation import PackageAugmentationExtensionPoint
from colcon_core.task import TaskExtensionPoint


class MockAugmentation(PackageAugmentationExtensionPoint):

    seen = []

    def augment_packages(self, descs, *, additional_argument_names=None):
        MockAugmentation.seen = sorted(d.name for d in descs)


class MockBuildTask(TaskExtensionPoint):

    async def build(self):
        pkg = self.context.pkg
        if pkg.name == 'mock_fail':
            return 3
        share = pathlib.Path(self.context.args.install_base) / 'share' / pkg.name
        share.mkdir(parents=True, exist_ok=True)
        deps = ','.join(sorted(self.context.dependencies))
        (share / 'mock_built').write_text(deps)
        (share / 'mock_workspace').write_text(','.join(MockAugmentation.seen))
        return 0
