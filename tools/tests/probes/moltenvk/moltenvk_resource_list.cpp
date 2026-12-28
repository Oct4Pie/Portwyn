// MVKResourceList against a plain vector: order, gaps, and objects it doesn't hold.
#include "MVKResourceList.h"

#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <memory>
#include <random>
#include <vector>

struct Object { uint32_t position = 0; };

static void expect(bool condition, const char* message) {
    if (!condition) { std::fprintf(stderr, "FAIL: %s\n", message); std::exit(1); }
}

static std::vector<Object*> contents(const MVKResourceList<Object>& list) {
    std::vector<Object*> objects;
    for (auto* object : list) { objects.push_back(object); }
    return objects;
}

int main() {
    std::mt19937 random(1);
    MVKResourceList<Object> list;
    std::vector<Object*> model;
    std::vector<std::unique_ptr<Object>> objects;
    for (int i = 0; i < 3000; i++) { objects.push_back(std::make_unique<Object>()); }

    expect(list.empty() && contents(list).empty(), "a new list is empty");
    for (int step = 0; step < 200000; step++) {
        // Fill, then drain, so that gaps are closed at many sizes.
        bool filling = (step / 5000) % 2 == 0;
        Object* object = objects[random() % objects.size()].get();
        auto found = std::find(model.begin(), model.end(), object);
        if (random() % 4 < (filling ? 3u : 1u)) {
            if (found == model.end()) { model.push_back(object); list.add(object, object->position); }
        } else {
            // Also asks for objects that aren't in the list.
            if (found != model.end()) { model.erase(found); }
            list.remove(object, object->position);
        }
        expect(list.size() == model.size() && list.empty() == model.empty(), "size");
        expect(model.empty() || list.front() == model.front(), "front");
        if (step % 50 == 0) { expect(contents(list) == model, "same objects in the same order"); }
    }

    // A position from another list must not remove the wrong object or miss this one.
    MVKResourceList<Object> first, second;
    Object a, b, c;
    first.add(&a, a.position);
    first.add(&b, b.position);
    second.add(&c, c.position);
    second.add(&a, a.position);
    first.remove(&a, a.position);
    expect(contents(first) == std::vector<Object*>{&b}, "object with a position from another list");
    first.remove(&a, a.position);
    first.remove(&c, c.position);
    expect(contents(first) == std::vector<Object*>{&b}, "object that isn't in the list");
    expect((contents(second) == std::vector<Object*>{&c, &a}), "other list unchanged");

    std::puts("PASS: resource list");
    return 0;
}
