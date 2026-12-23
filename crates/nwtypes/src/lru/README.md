# Weighted LRU cache

`WeightedLru` evicts the least recently used entries when their total weight
exceeds the budget. Use the size of each payload as its weight to limit memory use
when resources vary in size.
