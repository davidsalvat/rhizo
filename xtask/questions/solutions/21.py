maze = open("/task/maze.txt").read().split()
free = {(x, y) for y, row in enumerate(maze) for x, c in enumerate(row) if c != "#"}
edge, steps = {(0, 0)}, 0
while (29, 29) not in edge:
    free -= edge
    edge = {(x + a, y + b) for x, y in edge for a, b in ((0, 1), (1, 0), (0, -1), (-1, 0))} & free
    assert edge, "no way"
    steps += 1
steps
