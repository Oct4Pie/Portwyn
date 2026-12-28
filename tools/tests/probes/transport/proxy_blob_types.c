/* A worker's blob reply must hold shared memory of the right size, and nothing else. */
#include "proxy/proxy_context.c"
#include <stdio.h>

static int memory(size_t size)
{
    FILE *file = tmpfile();
    if (!file || ftruncate(fileno(file), size))
        return -1;
    return fileno(file);
}

/* Queue the worker's answer, then ask. */
static int blob(enum virgl_resource_fd_type type, size_t size)
{
    int fds[2];
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, fds))
        return -2;
    struct proxy_context ctx = {.socket = {.fd = fds[0]}};
    proxy_context_resource_table_init(&ctx);
    const struct render_context_op_create_resource_reply reply = {.fd_type = type};
    const int sent = memory(size);
    struct proxy_socket worker = {.fd = fds[1]};
    if (!proxy_socket_send_request_with_fds(&worker, &reply, sizeof(reply), &sent, 1))
        return -2;
    struct virgl_context_blob out = {0};
    const int result = proxy_context_get_blob(&ctx.base, 1, 1, 65536, 0, &out);
    close(fds[0]);
    close(fds[1]);
    return result;
}

int main(void)
{
    const int shared = blob(VIRGL_RESOURCE_FD_SHM, 65536);
    const int small = blob(VIRGL_RESOURCE_FD_SHM, 4096);
    const int dmabuf = blob(VIRGL_RESOURCE_FD_DMABUF, 65536);
    const int opaque = blob(VIRGL_RESOURCE_FD_OPAQUE, 65536);
    if (shared || small != -1 || dmabuf != -1 || opaque != -1) {
        printf("FAIL shared=%d small=%d dmabuf=%d opaque=%d\n", shared, small, dmabuf, opaque);
        return 1;
    }
    puts("blob reply types passed");
    return 0;
}
