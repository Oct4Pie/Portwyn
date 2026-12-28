/* The startup reserve must match the heap sizes in the KosmicKrisp patches. */
#include "portwyn_kk_reserve.h"
#undef NDEBUG
#include <assert.h>

#define GIB (UINT64_C(1) << 30)
#define MIB (UINT64_C(1) << 20)

static uint64_t
reserve(uint64_t ram, const char *app, const char *engine, bool variable_count, bool runtime_array)
{
   VkPhysicalDeviceVulkan12Features f = {
      .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
      .descriptorBindingVariableDescriptorCount = variable_count,
      .runtimeDescriptorArray = runtime_array,
   };
   VkPhysicalDeviceFeatures2 first = {
      .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = &f};
   VkDeviceCreateInfo info = {.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .pNext = &first};
   return portwyn_kk_device_reserve(ram, portwyn_kk_program(app, engine), &info);
}

int main(void)
{
   unsetenv("PORTWYN_KK_TEST_WORKING_SET_MIB");
   assert(reserve(16*GIB, "labwc", "mesa zink", false, false) == 450*MIB);
   assert(reserve(8*GIB, "labwc", "mesa zink", true, true) == 16*MIB);
   assert(reserve(8*GIB, "game.exe", "mesa zink", true, true) == 114*MIB);
   assert(reserve(8*GIB, NULL, "mesa zink", true, true) == 114*MIB);
   assert(reserve(8*GIB, NULL, "Wine WGL", false, false) == 16*MIB);
   assert(reserve(8*GIB, "game.exe", "DXVK", false, true) == 58*MIB);
   assert(reserve(8*GIB, "game.exe", "DXVK", true, true) == 450*MIB);
   assert(reserve(8*GIB, "game.exe", "vkd3d", true, true) == 450*MIB);
   assert(reserve(8*GIB, "game.exe", "VulkanDrv", false, false) == 58*MIB);
   assert(reserve(8*GIB, "game.exe", "Godot Engine", false, true) == 450*MIB);
   assert(reserve(8*GIB, NULL, "DXVK", false, false) == 450*MIB);
   assert(reserve(8*GIB, "game.exe", NULL, false, false) == 450*MIB);
   setenv("PORTWYN_KK_TEST_WORKING_SET_MIB", "5461", 1);
   assert(reserve(64*GIB, "game.exe", "DXVK", false, false) == 58*MIB);
   setenv("PORTWYN_KK_TEST_WORKING_SET_MIB", "8000", 1);
   assert(reserve(64*GIB, "game.exe", "DXVK", false, false) == 450*MIB);
   return 0;
}
