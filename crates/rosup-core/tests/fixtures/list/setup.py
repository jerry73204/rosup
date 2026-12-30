from setuptools import find_packages, setup

package_name = 'demo_py'

setup(
    name=package_name,
    version='0.0.0',
    packages=find_packages(exclude=['test']),
    data_files=[
        ('share/' + package_name, ['package.xml']),
    ],
    install_requires=['setuptools'],
    entry_points={
        'console_scripts': [
            'talker = demo_py.talker:main',
            "listener=demo_py.listener:main",
            # 'disabled = demo_py.disabled:main',
            'dash-name = demo_py.dash:main',
            # Adjacent literals, the rclpy examples' style.
            'split_name ='
            ' demo_py.split:main',
        ],
    },
)
