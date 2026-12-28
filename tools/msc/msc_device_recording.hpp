// Opt-in device-bound Fossilize capture. Local Portwyn patch only.
// SPDX-License-Identifier: MIT
#pragma once
#include "fossilize.hpp"
#include "vulkan/vulkan.h"
namespace Fossilize {
class PortwynDeviceRecording {
public:
    static bool requested();
    PortwynDeviceRecording(VkDevice device, PFN_vkGetDeviceProcAddr next,
                         const VkApplicationInfo *app, const void *features, bool allowed);
    ~PortwynDeviceRecording();
    StateRecorder *recorder();
    void finish();
private:
    struct Impl;
    Impl *impl;
};
}
