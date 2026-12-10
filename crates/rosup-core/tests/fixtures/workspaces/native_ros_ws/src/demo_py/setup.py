from setuptools import setup

package_name = 'demo_py'

setup(
    name=package_name,
    version='0.1.0',
    packages=[package_name],
    data_files=[
        ('share/ament_index/resource_index/packages', ['resource/' + package_name]),
        ('share/' + package_name, ['package.xml']),
    ],
    install_requires=['setuptools'],
    zip_safe=True,
    maintainer='dev',
    maintainer_email='dev@example.com',
    description='Native engine acceptance package demo_py',
    license='MIT',
    entry_points={'console_scripts': ['hello = demo_py.hello:main']},
)
