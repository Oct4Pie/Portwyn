/* SPDX-License-Identifier: MIT
 * Developer comparison of spawned macOS helpers. See virglrenderer !1737,
 * krunkit #127 and libkrun #1064. Call once on thread entry, never per frame.
 */
#pragma once

#include <mach/mach.h>
#include <mach/task_policy.h>
#include <pthread.h>
#include <pthread/qos.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

static inline void
portwyn_thread_qos(const char *key, const char *site, bool process_main, bool utility)
{
   const char *mode = getenv(key);
   if (!mode || (*mode != '0' && *mode != '1') || mode[1])
      return;

   task_category_policy_data_t role = {0};
   mach_msg_type_number_t count = TASK_CATEGORY_POLICY_COUNT;
   boolean_t def = FALSE;
   kern_return_t query = task_policy_get(mach_task_self(), TASK_CATEGORY_POLICY,
                                         (task_policy_t)&role, &count, &def);
   kern_return_t change = KERN_SUCCESS;
   int request = 0;
   if (*mode == '1') {
      /* Keep an existing task role and any positive guest nice request.
       * Set the thread class first so main never inherits interactive QoS
       * when the process cap lifts. */
      if (!utility)
         request = pthread_set_qos_class_self_np(QOS_CLASS_USER_INITIATED, 0);
      if (process_main && !request && query == KERN_SUCCESS && !def &&
          role.role == TASK_UNSPECIFIED) {
         task_category_policy_data_t app = { .role = TASK_DEFAULT_APPLICATION };
         change = task_policy_set(mach_task_self(), TASK_CATEGORY_POLICY,
                                  (task_policy_t)&app, TASK_CATEGORY_POLICY_COUNT);
      }
   }

   thread_extended_info_data_t info = {0};
   count = THREAD_EXTENDED_INFO_COUNT;
   kern_return_t status = thread_info(pthread_mach_thread_np(pthread_self()),
                                      THREAD_EXTENDED_INFO, (thread_info_t)&info, &count);
   fprintf(stderr, "PORTWYN_THREAD_QOS pid=%d site=%s mode=%c role_before=%d "
           "query=%d default=%d change=%d request=%d assigned=%u base=%d status=%d\n",
           getpid(), site, *mode, role.role, query, def, change, request,
           (unsigned)qos_class_self(), info.pth_priority, status);
}
