from functools import cache
@cache
def ways(n):
    if n < 0 or n in (13, 34, 55):
        return 0
    return 1 if n == 0 else ways(n - 1) + ways(n - 3) + ways(n - 4)
ways(70)
