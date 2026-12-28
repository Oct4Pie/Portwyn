#include "portwyn_thread_qos.h"

void portwyn_vmm_thread_qos(bool coordinator)
{
    portwyn_thread_qos("PORTWYN_VMM_USER_INITIATED", coordinator ? "coordinator" : "vcpu",
                     coordinator, false);
}
