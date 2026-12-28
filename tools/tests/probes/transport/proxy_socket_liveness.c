/* Exercise the actual pinned proxy_socket.c, without a VM or game disk. */
#include "proxy/proxy_socket.h"
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <sys/socket.h>
#include <unistd.h>

void proxy_log(const char *fmt, ...)
{
   (void)fmt;
}

int main(void)
{
   int fds[2];
   if (socketpair(AF_UNIX, SOCK_STREAM, 0, fds))
      return 2;
   struct proxy_socket socket = { .fd = fds[0] };
   if (!proxy_socket_is_connected(&socket))
      return 3;
   if (write(fds[1], "x", 1) != 1 || !proxy_socket_is_connected(&socket))
      return 4;
   if (!proxy_socket_wait_reply(&socket, 0))
      return 9; /* Queued data is a reply. */
   char byte;
   if (recv(fds[0], &byte, 1, MSG_DONTWAIT) != 1 || byte != 'x')
      return 5; /* A health probe must not consume protocol bytes. */
   if (proxy_socket_wait_reply(&socket, 20))
      return 10; /* A silent peer must not hold the caller. */
   if (shutdown(fds[1], SHUT_WR))
      return 6;
   if (proxy_socket_is_connected(&socket)) {
      fputs("FAIL: readable EOF reported as healthy\n", stderr);
      return 7;
   }
   close(fds[1]);
   if (proxy_socket_is_connected(&socket))
      return 8;
   close(fds[0]);

   /* 1,000 submits must fit while the worker is busy. */
   int pair[2];
   if (!proxy_socket_pair(pair) || fcntl(pair[0], F_SETFL, O_NONBLOCK))
      return 11;
   char submit[256] = { 0 };
   for (int i = 0; i < 1000; i++) {
      if (send(pair[0], submit, sizeof(submit), 0) != (ssize_t)sizeof(submit)) {
         fprintf(stderr, "FAIL: the socket is full after %d submits\n", i);
         return 12;
      }
   }
   close(pair[0]);
   close(pair[1]);
   puts("proxy socket: idle, silent, queued data, readable EOF and closed peer passed; 1000 submits wait");
   return 0;
}
