import unittest

from app_updates import origins, sizes


def path(name, letter="a"):
    return f"/nix/store/{letter * 32}-{name}"


class OriginsTest(unittest.TestCase):
    def setUp(self):
        system, one, two, lib, libc, unit = map(path, ("nixos-system-1", "one-1.0", "two-2.0", "lib-3.0", "libc-4", "unit-x.service"))
        info = {system: (1, [one, two, unit]), one: (1, [lib]), two: (1, [libc]), lib: (1, [libc]), libc: (1, []), unit: (1, [])}
        needs = {path("one-1.1", "b"): [path("fresh-1.0", "b")], path("fresh-1.0", "b"): [path("deep-1.0", "b"), path("fresh-1.0", "b")]}
        self.found = origins.Origins(sizes.Sizes(info, [[one], [two]]), needs)

    def text(self, name):
        return origins.describe(self.found.of(path(name, "b")))

    def test_who_needs_it(self):
        self.assertEqual(self.text("one-1.1"), ["1.0 → 1.1", "One of your apps"])
        self.assertEqual(self.text("lib-3.0"), ["3.0, built again with newer parts", "Belongs to one"])
        self.assertEqual(self.text("libc-5.drv"), ["4 → 5", "Used by one, two"])
        self.assertEqual(self.text("unit-x.service.drv"), ["Part of NixOS itself"])

    def test_new_packages_are_followed_up(self):
        self.assertEqual(self.text("deep-1.0"), ["1.0 · new", "Belongs to one"])

    def test_nothing_is_made_up(self):
        self.assertEqual(self.text("other-1.0")[1][:9], "Only used")
        self.assertEqual(self.text("source")[1][:9], "Only used")
        self.assertEqual(self.text("lib-2.0")[0], "2.0")  # not "3.0 → 2.0"
