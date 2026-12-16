namespace CrossPaste.Core;

/// <summary>
/// Thread-safe, deterministic LRU cache bounded by both entry count and aggregate byte cost.
/// Replaces cliff-edge <c>ConcurrentDictionary.Clear()</c> eviction across Windows media caches
/// (Windows counterpart of macOS PR #270's byte-budgeted LRU <c>ImageCache</c>).
/// </summary>
public sealed class BoundedByteLruCache<TKey, TValue> where TKey : notnull
{
    private sealed class CacheNode
    {
        public required TKey Key { get; init; }
        public required TValue Value { get; set; }
        public long ByteCost { get; set; }
    }

    private readonly object _gate = new();
    private readonly Dictionary<TKey, LinkedListNode<CacheNode>> _map;
    private readonly LinkedList<CacheNode> _order = new();
    private readonly int _maxEntries;
    private readonly long _maxBytes;
    private long _totalBytes;

    public BoundedByteLruCache(
        int maxEntries,
        long maxBytes = long.MaxValue,
        IEqualityComparer<TKey>? comparer = null)
    {
        if (maxEntries <= 0)
        {
            throw new ArgumentOutOfRangeException(nameof(maxEntries), "maxEntries must be positive.");
        }
        if (maxBytes <= 0)
        {
            throw new ArgumentOutOfRangeException(nameof(maxBytes), "maxBytes must be positive.");
        }

        _maxEntries = maxEntries;
        _maxBytes = maxBytes;
        _map = new Dictionary<TKey, LinkedListNode<CacheNode>>(comparer);
    }

    public int MaxEntries => _maxEntries;
    public long MaxBytes => _maxBytes;

    public int Count
    {
        get
        {
            lock (_gate)
            {
                return _map.Count;
            }
        }
    }

    public long TotalBytes
    {
        get
        {
            lock (_gate)
            {
                return _totalBytes;
            }
        }
    }

    public bool TryGet(TKey key, out TValue value)
    {
        lock (_gate)
        {
            if (_map.TryGetValue(key, out var node))
            {
                if (node != _order.First)
                {
                    _order.Remove(node);
                    _order.AddFirst(node);
                }
                value = node.Value.Value;
                return true;
            }

            value = default!;
            return false;
        }
    }

    public void Set(TKey key, TValue value, long byteCost = 0)
    {
        var sanitizedCost = Math.Max(0L, byteCost);
        lock (_gate)
        {
            if (_map.TryGetValue(key, out var existing))
            {
                _totalBytes = Math.Max(0L, _totalBytes - existing.Value.ByteCost);
                existing.Value.Value = value;
                existing.Value.ByteCost = sanitizedCost;
                _totalBytes += sanitizedCost;
                if (existing != _order.First)
                {
                    _order.Remove(existing);
                    _order.AddFirst(existing);
                }
            }
            else
            {
                var entry = new CacheNode
                {
                    Key = key,
                    Value = value,
                    ByteCost = sanitizedCost,
                };
                var node = new LinkedListNode<CacheNode>(entry);
                _order.AddFirst(node);
                _map[key] = node;
                _totalBytes += sanitizedCost;
            }

            EvictOverBudgetLocked();
        }
    }

    public bool TryRemove(TKey key, out TValue value)
    {
        lock (_gate)
        {
            if (_map.Remove(key, out var node))
            {
                _order.Remove(node);
                _totalBytes = Math.Max(0L, _totalBytes - node.Value.ByteCost);
                value = node.Value.Value;
                return true;
            }

            value = default!;
            return false;
        }
    }

    public void Clear()
    {
        lock (_gate)
        {
            _map.Clear();
            _map.TrimExcess();
            _order.Clear();
            _totalBytes = 0;
        }
    }

    private void EvictOverBudgetLocked()
    {
        while (_order.Last is { } oldest
            && (_map.Count > _maxEntries || (_map.Count > 1 && _totalBytes > _maxBytes)))
        {
            _order.RemoveLast();
            _map.Remove(oldest.Value.Key);
            _totalBytes = Math.Max(0L, _totalBytes - oldest.Value.ByteCost);
        }
    }
}
