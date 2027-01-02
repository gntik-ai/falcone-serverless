import numpy as np


def main(params):
    matrix = np.array(params)
    return (matrix @ matrix).tolist()
