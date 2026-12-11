from setuptools import setup

setup(
    name='py_pkg',
    entry_points={
        'console_scripts': [
            'py_talker = py_pkg.talker:main',
            'py_listener = py_pkg.listener:main',
        ],
    },
)
