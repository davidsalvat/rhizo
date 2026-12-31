book = open("/task/book.txt").read().splitlines()
print(book[book.index("Section 2718") + 1])
