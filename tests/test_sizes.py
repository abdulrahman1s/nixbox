import unittest

from app_updates import sizes


def path(name):
    return f"/nix/store/{'a' * 32}-{name}"


def graph():
    """Two apps share a library that needs libc; one app has its own data."""
    system, one, one_man, two, lib, libc, data, unit = map(path, (
        "nixos-system-1", "one-1.0", "one-1.0-man", "two-2.0", "lib-3", "libc-4", "data-5", "unit"))
    info = {system: (1, [one, one_man, two, unit]), one: (10, [one, lib, data]), one_man: (2, []), two: (20, [lib]),
            lib: (100, [libc]), libc: (1000, [libc]), data: (5, []), unit: (3, [libc])}
    return sizes.Sizes(info, [[one, one_man], [two]]), system, one, two, lib, libc, data


class SizesTest(unittest.TestCase):
    def test_names(self):
        for name, expected in {"python3-3.14.10": ("python3", "3.14.10"), "ffmpeg-9.0.2-lib": ("ffmpeg (lib)", "9.0.2"),
                               "gtk+3-3.24.52": ("gtk+3", "3.24.52"), "brave-sandboxed": ("brave", ""),
                               "app-0-unstable-2026-01-02": ("app", "0-unstable-2026-01-02"), "unit": ("unit", "")}.items():
            self.assertEqual(sizes.split_name(path(name)), expected)

    def test_full_and_users(self):
        data, _system, one, two, lib, libc, extra = graph()
        self.assertEqual((data.full(one), data.full(two)), (1117, 1120))
        self.assertEqual([node.name for node in data.used_by(libc)], ["one", "two"])
        self.assertEqual([node.name for node in data.used_by(extra)], ["one"])

    def test_overview_adds_up(self):
        data, system, one, two, lib, libc, _extra = graph()
        top = data.overview(system)
        self.assertEqual(top.size, sum(node.own for node in data.nodes.values()))
        found = {part.node.id: part for part in top.parts}
        self.assertEqual({name: part.size for name, part in found.items()},
                         {one: 17, two: 20, sizes.SHARED: 1100, sizes.NIXOS: 4})
        # libc is also used by NixOS, so it is not below lib.
        self.assertEqual([part.node.id for part in found[sizes.SHARED].parts], [libc, lib])

    def test_inside_an_app(self):
        data, _system, one, _two, lib, libc, extra = graph()
        top = data.tree(one)
        self.assertEqual(top.size, data.full(one))
        self.assertEqual([part.node.id for part in top.parts], [lib, extra])
        self.assertEqual([part.node.id for part in top.parts[0].parts], [libc])

    def test_an_apps_own_part_and_what_it_shares(self):
        data, system, one, _two, lib, libc, extra = graph()
        part = next(part for part in data.overview(system).parts if part.node.id == one)
        top = data.inside(part)
        self.assertEqual((top.size, top.size), (data.full(one), top.node.own + sum(part.size for part in top.parts)))
        self.assertEqual([part.node.id for part in top.parts], [sizes.SHARED, extra])
        self.assertEqual([part.node.id for part in top.parts[0].parts], [lib])

    def test_a_cycle_ends(self):
        a, b, c = map(path, ("a-1", "b-1", "c-1"))
        data = sizes.Sizes({a: (1, [b]), b: (2, [c]), c: (4, [b])}, [[a]])
        self.assertEqual(data.tree(a).size, 7)
