#ifndef PORTQUARRY_BRIDGE_H
#define PORTQUARRY_BRIDGE_H

#include <TargetConditionals.h>
#include "../../mobile/PortQuarryMobile.h"

#if !TARGET_OS_SIMULATOR
#include <sys/types.h>
int csops(pid_t pid, unsigned int ops, void *address, size_t size);
void pq_ios_jit_allow_legacy(bool allowed);
bool pq_ios_jit_available(void);
bool pq_ios_jit_prepare(void);
void pq_ios_jit_log(const char *message);
bool pq_diagnostics_start(const char *path);
void pq_diagnostics_stop(void);
bool pq_crash_install(const char *directory, const char *header, char *report, size_t capacity);
void pq_crash_note(const char *message);
void pq_crash_fatal(const char *message);
void pq_crash_test(const char *kind);
#endif

#endif
