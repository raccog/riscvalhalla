#pragma once
#include <stddef.h>
void *memcpy(void *dest, const void *src, size_t len);
void *memset(void *dest, int byte, size_t len);
int strcmp(const char *s1, const char *s2);
char *strcpy(char *dest, const char *src);
