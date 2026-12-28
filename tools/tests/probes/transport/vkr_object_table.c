/* The renderer's object table against a plain list, with IDs that share a home slot,
 * pools of sets that are reset, and more objects than the first size holds. */
#undef NDEBUG
#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef uint64_t vkr_object_id;
struct vkr_object {
   uint64_t id;
};
#include "table.h"

enum { OBJECTS = 6000, SETS = 1024 };
static struct vkr_object *model[OBJECTS];
static uint64_t ids[OBJECTS];

static struct vkr_object *
make(uint64_t id)
{
   struct vkr_object *obj = calloc(1, sizeof(*obj));
   assert(obj);
   obj->id = id;
   return obj;
}

static void
check(const struct vkr_object_table *table)
{
   uint32_t count = 0;
   for (unsigned i = 0; i < OBJECTS; i++) {
      assert(vkr_object_table_search(table, ids[i]) == model[i]);
      count += model[i] != NULL;
   }
   assert(table->count == count && count <= table->mask / 2 + 1);
}

/* The most slots a search reads. */
static unsigned
longest(const struct vkr_object_table *table)
{
   unsigned most = 0;
   for (uint32_t home = 0; home <= table->mask; home++) {
      unsigned n = 1;
      while (table->slots[(home + n - 1) & table->mask].id)
         n++;
      most = n > most ? n : most;
   }
   return most;
}

int
main(void)
{
   struct vkr_object_table table;
   assert(vkr_object_table_init(&table));

   /* A third count up as Venus does, a third share the last home slots, so their run wraps. */
   uint64_t next = 1;
   for (unsigned i = 0; i < OBJECTS; i++) {
      if (i % 3 == 0) {
         ids[i] = (1u << 20) + i;
      } else if (i % 3 == 1 && i < 600) {
         while (vkr_object_table_home(&table, next) < table.mask - 1)
            next++;
         ids[i] = next++;
      } else {
         ids[i] = UINT64_MAX - i;
      }
   }

   unsigned seed = 1;
   for (unsigned step = 0; step < 200000; step++) {
      seed = seed * 1103515245u + 12345u;
      /* Mostly the first 600 first, so runs form before the table grows. */
      const unsigned i = (seed >> 8) % (step < 50000 ? 600 : OBJECTS);
      if (model[i]) {
         struct vkr_object twin = { ids[i] };
         assert(!vkr_object_table_add(&table, &twin));
         vkr_object_table_remove(&table, &twin);
         assert(vkr_object_table_search(&table, ids[i]) == model[i]);
         vkr_object_table_remove(&table, model[i]);
         free(model[i]);
         model[i] = NULL;
      } else {
         model[i] = make(ids[i]);
         assert(vkr_object_table_add(&table, model[i]));
      }
      if (step % 1000 == 0)
         check(&table);
   }
   check(&table);

   struct vkr_object none = { 0 };
   assert(!vkr_object_table_add(&table, &none) && !vkr_object_table_search(&table, 0));
   vkr_object_table_remove(&table, &none);
   check(&table);

   /* Resetting pools leaves searches and the size as they were. */
   const unsigned before = longest(&table);
   const uint32_t mask = table.mask;
   static struct vkr_object sets[SETS];
   for (unsigned round = 0; round < 200; round++) {
      for (unsigned i = 0; i < SETS; i++) {
         sets[i].id = (1u << 24) + round * SETS + i;
         assert(vkr_object_table_add(&table, &sets[i]));
      }
      for (unsigned i = 0; i < SETS; i++)
         vkr_object_table_remove(&table, &sets[i]);
   }
   assert(longest(&table) == before && table.mask == mask);
   check(&table);

   vkr_object_table_fini(&table);
   return 0;
}
